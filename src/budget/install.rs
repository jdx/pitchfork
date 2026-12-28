//! Installing and removing the budget service: `pitchfork budget enable` and
//! `disable`.

use crate::Result;
use crate::budget::client::Client;
use crate::budget::config::{Config, Paths};
use crate::budget::server::SERVICE_ACCOUNT;
use miette::{Context, IntoDiagnostic, bail};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

/// What `enable` was asked to set. What is `None` stays as it is.
#[derive(Debug, Default)]
pub struct Changes {
    pub cpu: Option<f64>,
    pub memory: Option<String>,
    pub account_share: Option<u8>,
    pub group: Option<String>,
}

impl Changes {
    fn apply(&self, text: &str) -> Result<String> {
        // Edited in place, to keep comments and exceptions for accounts.
        let mut doc: toml_edit::DocumentMut = text.parse().into_diagnostic()?;
        if let Some(cpu) = self.cpu {
            doc["cpu"] = toml_edit::value(cpu);
        }
        if let Some(memory) = &self.memory {
            doc["memory"] = toml_edit::value(memory);
        }
        if let Some(share) = self.account_share {
            doc["account_share"] = toml_edit::value(i64::from(share));
        }
        match self.group.as_deref() {
            None => {}
            Some("") => {
                doc.remove("group");
            }
            Some(group) => doc["group"] = toml_edit::value(group),
        }
        Ok(doc.to_string())
    }
}

/// Where the service's own copy of pitchfork goes. The one that ran `enable`
/// is often in someone's home directory, where they could replace it.
fn binary() -> PathBuf {
    PathBuf::from(if cfg!(target_os = "macos") {
        "/Library/PrivilegedHelperTools/dev.jdx.pitchfork.budget"
    } else {
        "/usr/local/libexec/pitchfork/pitchfork-budget"
    })
}

#[cfg(target_os = "linux")]
const REGISTRATION: &str = "/etc/systemd/system/pitchfork-budget.service";
#[cfg(target_os = "macos")]
const REGISTRATION: &str = "/Library/LaunchDaemons/dev.jdx.pitchfork.budget.plist";

/// Root is given up by the service itself, once it has its socket.
#[cfg(target_os = "linux")]
fn registration(binary: &str) -> String {
    format!(
        "\
[Unit]
Description=CPU and memory budget shared by all accounts (pitchfork)
Documentation=https://pitchfork.jdx.dev/guides/resource-reservations
StartLimitIntervalSec=0

[Service]
ExecStart={binary} budget serve
Restart=always
RestartSec=1
LimitNOFILE=10240
NoNewPrivileges=yes
ProtectSystem=strict
ProtectHome=yes
ReadWritePaths=/run
PrivateTmp=yes
PrivateDevices=yes
ProtectKernelTunables=yes
ProtectKernelModules=yes
ProtectControlGroups=yes
RestrictAddressFamilies=AF_UNIX
CapabilityBoundingSet=CAP_CHOWN CAP_DAC_OVERRIDE CAP_FOWNER CAP_SETGID CAP_SETUID

[Install]
WantedBy=multi-user.target
"
    )
}

#[cfg(target_os = "macos")]
fn registration(binary: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>Label</key>
	<string>dev.jdx.pitchfork.budget</string>
	<key>ProgramArguments</key>
	<array>
		<string>{binary}</string>
		<string>budget</string>
		<string>serve</string>
	</array>
	<key>RunAtLoad</key>
	<true/>
	<key>KeepAlive</key>
	<true/>
	<key>ThrottleInterval</key>
	<integer>1</integer>
	<key>HardResourceLimits</key>
	<dict>
		<key>NumberOfFiles</key>
		<integer>10240</integer>
	</dict>
	<key>StandardErrorPath</key>
	<string>/var/log/pitchfork-budget.log</string>
</dict>
</plist>
"#
    )
}

/// Install the service, or bring an installed one up to date.
pub fn enable(changes: &Changes) -> Result<()> {
    let paths = machine_paths("enable")?;
    let old = match std::fs::read_to_string(&paths.config) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e).into_diagnostic(),
    };
    let new = changes.apply(&old)?;
    // All checked before anything is changed.
    let config: Config = toml::from_str(&new).into_diagnostic()?;
    config
        .budget()
        .wrap_err("choose what to share with --cpu and --memory")?;
    if let Some(group) = &config.group
        && nix::unistd::Group::from_name(group)
            .into_diagnostic()?
            .is_none()
    {
        bail!("there is no group {group}");
    }
    #[cfg(target_os = "linux")]
    if !Path::new("/run/systemd/system").exists() {
        bail!(
            "this needs systemd; with another init system, create the account {SERVICE_ACCOUNT}, write {} and have it run `pitchfork budget serve` as root",
            paths.config.display()
        );
    }

    create_account()?;
    let binary = binary();
    install_file(
        &binary,
        &std::fs::read(&*crate::env::PITCHFORK_BIN).into_diagnostic()?,
        0o755,
    )?;
    if new != old {
        install_file(&paths.config, new.as_bytes(), 0o644)?;
    }
    install_file(
        Path::new(REGISTRATION),
        registration(&binary.to_string_lossy()).as_bytes(),
        0o644,
    )?;
    start()?;

    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        match Client::connect(&paths).and_then(|mut c| c.snapshot()) {
            Ok(_) => return Ok(()),
            Err(e) if Instant::now() >= deadline => {
                bail!("the service was installed and does not answer: {e}\n{LOG_HINT}");
            }
            Err(_) => std::thread::sleep(Duration::from_millis(100)),
        }
    }
}

#[cfg(target_os = "linux")]
const LOG_HINT: &str = "See `journalctl -u pitchfork-budget`.";
#[cfg(target_os = "macos")]
const LOG_HINT: &str = "See /var/log/pitchfork-budget.log.";

/// Remove the service and its configuration. Returns whether it was there.
pub fn disable() -> Result<bool> {
    let paths = machine_paths("disable")?;
    let was_installed = paths.installed() || Path::new(REGISTRATION).exists();
    if Path::new(REGISTRATION).exists() {
        stop()?;
    }
    for file in [
        REGISTRATION.into(),
        binary(),
        paths.config.clone(),
        paths.socket(),
        paths.state_dir().join("leases.json"),
        paths.state_dir().join("lock"),
    ] {
        match std::fs::remove_file(&file) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                return Err(e)
                    .into_diagnostic()
                    .wrap_err_with(|| format!("cannot remove {}", file.display()));
            }
            _ => {}
        }
    }
    let _ = std::fs::remove_dir(paths.state_dir());
    let _ = std::fs::remove_dir(&paths.dir);
    #[cfg(target_os = "linux")]
    let _ = binary().parent().map(std::fs::remove_dir);
    #[cfg(target_os = "linux")]
    run("systemctl", &["daemon-reload"])?;
    Ok(was_installed)
}

fn machine_paths(action: &str) -> Result<Paths> {
    if !nix::unistd::geteuid().is_root() {
        bail!("this changes the whole machine: run `sudo pitchfork budget {action}`");
    }
    if std::env::var_os("PITCHFORK_BUDGET_DIR").is_some() {
        bail!("PITCHFORK_BUDGET_DIR is set, and an installed service would not use it");
    }
    Ok(Paths::locate())
}

/// Write `path` in one step, in a directory only root can change.
fn install_file(path: &Path, content: &[u8], mode: u32) -> Result<()> {
    let result: Result<()> = (|| {
        let dir = path.parent().expect("an absolute path");
        if !dir.exists() {
            std::fs::create_dir_all(dir).into_diagnostic()?;
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o755))
                .into_diagnostic()?;
        }
        for dir in dir.canonicalize().into_diagnostic()?.ancestors() {
            let meta = std::fs::metadata(dir).into_diagnostic()?;
            if meta.uid() != 0 || meta.mode() & 0o022 != 0 {
                bail!("accounts other than root can change {}", dir.display());
            }
        }
        let new = path.with_extension("new");
        let _ = std::fs::remove_file(&new);
        std::fs::write(&new, content).into_diagnostic()?;
        std::fs::set_permissions(&new, std::fs::Permissions::from_mode(mode)).into_diagnostic()?;
        std::fs::rename(&new, path).into_diagnostic()?;
        // Where SELinux is in use, a new file needs its label to be run.
        #[cfg(target_os = "linux")]
        let _ = Command::new("restorecon").arg(path).output();
        Ok(())
    })();
    result.wrap_err_with(|| format!("cannot install {}", path.display()))
}

fn run(program: &str, args: &[&str]) -> Result<()> {
    let output = Command::new(program)
        .args(args)
        .output()
        .into_diagnostic()
        .wrap_err_with(|| format!("cannot run {program}"))?;
    if !output.status.success() {
        bail!(
            "`{program} {}` failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn start() -> Result<()> {
    run("systemctl", &["daemon-reload"])?;
    run("systemctl", &["enable", "pitchfork-budget.service"])?;
    run("systemctl", &["restart", "pitchfork-budget.service"])
}

#[cfg(target_os = "linux")]
fn stop() -> Result<()> {
    run(
        "systemctl",
        &["disable", "--now", "pitchfork-budget.service"],
    )
}

#[cfg(target_os = "macos")]
fn start() -> Result<()> {
    stop()?;
    // Launchd can take a moment to let go of the service just stopped.
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        match run("launchctl", &["bootstrap", "system", REGISTRATION]) {
            Err(_) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(200)),
            result => return result,
        }
    }
}

#[cfg(target_os = "macos")]
fn stop() -> Result<()> {
    const SERVICE: &str = "system/dev.jdx.pitchfork.budget";
    if run("launchctl", &["print", SERVICE]).is_ok() {
        run("launchctl", &["bootout", SERVICE])?;
    }
    Ok(())
}

fn account_exists() -> Result<bool> {
    let user = nix::unistd::User::from_name(SERVICE_ACCOUNT).into_diagnostic()?;
    Ok(user.is_some())
}

#[cfg(target_os = "linux")]
fn create_account() -> Result<()> {
    if account_exists()? {
        return Ok(());
    }
    run(
        "useradd",
        &[
            "--system",
            "--user-group",
            "--no-create-home",
            "--home-dir",
            "/nonexistent",
            "--shell",
            "/usr/sbin/nologin",
            SERVICE_ACCOUNT,
        ],
    )
}

#[cfg(target_os = "macos")]
fn create_account() -> Result<()> {
    use nix::unistd::{Gid, Group, Uid, User};
    if account_exists()? {
        return Ok(());
    }
    // Left by an earlier attempt that did not get further.
    let group = Group::from_name(SERVICE_ACCOUNT).into_diagnostic()?;
    let group = group.map(|g| g.gid.as_raw());
    // IDs below 500 are for services, and those from 400 seldom used.
    let id = (400..500)
        .find(|id| {
            let free = matches!(Group::from_gid(Gid::from_raw(*id)), Ok(None));
            matches!(User::from_uid(Uid::from_raw(*id)), Ok(None))
                && group.map_or(free, |gid| gid == *id || free)
        })
        .ok_or_else(|| miette::miette!("there is no free ID for the account {SERVICE_ACCOUNT}"))?
        .to_string();
    let gid = group.map_or_else(|| id.clone(), |gid| gid.to_string());
    let group = format!("/Groups/{SERVICE_ACCOUNT}");
    let user = format!("/Users/{SERVICE_ACCOUNT}");
    // `-create` replaces what is there already.
    run("dscl", &[".", "-create", &group, "PrimaryGroupID", &gid])?;
    for (key, value) in [
        ("PrimaryGroupID", gid.as_str()),
        // Matches no password.
        ("Password", "*"),
        ("UserShell", "/usr/bin/false"),
        ("NFSHomeDirectory", "/var/empty"),
        ("RealName", "pitchfork budget"),
        ("IsHidden", "1"),
        // Last: with it the account exists.
        ("UniqueID", id.as_str()),
    ] {
        run("dscl", &[".", "-create", &user, key, value])?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_was_asked_for_changes() {
        let old = "# ours\ncpu = 8.0\nmemory = \"32GB\"\ngroup = \"builders\"\n\n[accounts.ci]\nshare = 90\n";
        assert_eq!(Changes::default().apply(old).unwrap(), old);
        let new = Changes {
            cpu: Some(48.0),
            group: Some(String::new()),
            account_share: Some(60),
            ..Changes::default()
        }
        .apply(old)
        .unwrap();
        assert!(new.starts_with("# ours\n"), "{new}");
        let config: Config = toml::from_str(&new).unwrap();
        assert_eq!(config.cpu, Some(48.0));
        assert_eq!(config.memory.as_deref(), Some("32GB"));
        assert_eq!((config.group, config.account_share), (None, 60));
        assert_eq!(config.accounts["ci"].share, 90);
    }

    #[test]
    fn the_registration_runs_the_installed_copy() {
        let text = registration("/opt/pitchfork");
        assert!(text.contains("/opt/pitchfork"));
        #[cfg(target_os = "macos")]
        plist::Value::from_reader(std::io::Cursor::new(text)).unwrap();
    }
}
