//! Which project directories may start daemons without being asked.
//!
//! Entering a directory starts its `auto = ["start"]` daemons, so a
//! `pitchfork.toml` in a repository someone else wrote would run commands on
//! `cd`. A project's configuration is used for that only once the user has run
//! `pitchfork trust` on the directory holding it. Commands that name a daemon,
//! such as `pitchfork start`, are the user's own request and do not ask.

use crate::daemon_id::DaemonId;
use crate::error::FileError;
use crate::pitchfork_toml::{
    PitchforkToml, PitchforkTomlAuto, is_dot_config_pitchfork, is_global_config,
};
use crate::state_file::StateFile;
use crate::{Result, env, extra_configs};
use miette::{IntoDiagnostic, WrapErr, bail};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

const CONFIG_NAMES: [&str; 4] = [
    ".config/pitchfork.toml",
    ".config/pitchfork.local.toml",
    "pitchfork.toml",
    "pitchfork.local.toml",
];

fn trust_file() -> PathBuf {
    env::PITCHFORK_STATE_DIR.join("trusted.toml")
}

/// The trusted project directories, each an absolute path without symlinks.
///
/// A directory's entry covers the configuration files of that directory only,
/// not those of directories below it.
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
pub struct TrustStore {
    #[serde(default)]
    dirs: BTreeSet<PathBuf>,
}

impl TrustStore {
    /// Read the store, creating it on first use from the projects pitchfork
    /// already auto-started; see [`previously_auto_started`].
    pub fn load() -> Result<Self> {
        Self::load_from(&trust_file(), || {
            let state = StateFile::read(&*env::PITCHFORK_STATE_FILE)?;
            Ok(previously_auto_started(&state))
        })
    }

    fn load_from(path: &Path, seed: impl FnOnce() -> Result<BTreeSet<PathBuf>>) -> Result<Self> {
        // Writes replace the file in one step, so reading needs no lock.
        if let Some(store) = Self::read(path)? {
            return Ok(store);
        }
        let _lock = lock(path)?;
        if let Some(store) = Self::read(path)? {
            return Ok(store);
        }
        let store = Self { dirs: seed()? };
        store.write(path)?;
        for dir in &store.dirs {
            info!(
                "trusting {}, whose daemons pitchfork already started automatically",
                display(dir)
            );
        }
        Ok(store)
    }

    fn update(edit: impl FnOnce(&mut Self)) -> Result<()> {
        // Create the file first: were this edit to create it, projects in use
        // before the upgrade would never be added.
        Self::load()?;
        let path = trust_file();
        let _lock = lock(&path)?;
        let mut store = Self::read(&path)?.unwrap_or_default();
        edit(&mut store);
        store.write(&path)
    }

    fn read(path: &Path) -> Result<Option<Self>> {
        let raw = match std::fs::read_to_string(path) {
            Ok(raw) => raw,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(source) => {
                return Err(FileError::ReadError {
                    path: path.to_path_buf(),
                    source,
                }
                .into());
            }
        };
        toml::from_str(&raw)
            .into_diagnostic()
            .wrap_err_with(|| format!("failed to parse {}", path.display()))
            .map(Some)
    }

    fn write(&self, path: &Path) -> Result<()> {
        let raw = toml::to_string(self).map_err(|source| FileError::SerializeError {
            path: path.to_path_buf(),
            source,
        })?;
        StateFile::write_raw(path, &raw)?;
        // Under sudo the state directory belongs to the invoking user, who has
        // to be able to change this file later.
        #[cfg(unix)]
        if let Some((uid, gid)) = crate::supervisor::state_owner_ids()
            && let Err(e) = std::os::unix::fs::chown(path, Some(uid), Some(gid))
        {
            warn!("failed to change ownership of {}: {e}", path.display());
        }
        Ok(())
    }

    /// Whether `dir` (normalized) is trusted, itself or through the main
    /// checkout of the git worktree it is in.
    pub fn trusts(&self, dir: &Path) -> bool {
        self.dirs.contains(dir)
            || main_checkout_counterpart(dir).is_some_and(|main| self.dirs.contains(&main))
    }
}

fn lock(path: &Path) -> Result<Option<xx::fslock::LockFile>> {
    xx::fslock::get(path, false)
        .into_diagnostic()
        .wrap_err_with(|| format!("failed to acquire lock on {}", path.display()))
}

/// Trust the project in `dir`.
pub fn trust(dir: &Path) -> Result<()> {
    let dir = extra_configs::normalize(dir);
    // The file is TOML, which holds only UTF-8.
    if dir.to_str().is_none() {
        bail!("cannot trust {}: its path is not UTF-8", display(&dir));
    }
    TrustStore::update(|store| {
        store.dirs.insert(dir);
    })
}

/// Stop trusting the project in `dir`. Returns the main checkout that still
/// makes it trusted, if any.
pub fn untrust(dir: &Path) -> Result<Option<PathBuf>> {
    let dir = extra_configs::normalize(dir);
    TrustStore::update(|store| {
        store.dirs.remove(&dir);
    })?;
    let store = TrustStore::load()?;
    Ok(main_checkout_counterpart(&dir).filter(|main| store.dirs.contains(main)))
}

/// Seed the store when this version first runs; see
/// [`previously_auto_started`]. Called before the supervisor starts anything,
/// so a daemon the user starts by hand later is not mistaken for one that was
/// started automatically before the upgrade.
pub fn seed() {
    if let Err(e) = TrustStore::load() {
        warn!("failed to load trusted projects: {e}");
    }
}

/// The project directories whose auto-start daemons are in `state`.
///
/// Trust was introduced after auto-start. A project whose auto-start daemons
/// have already run keeps working after the upgrade, since asking about it
/// would protect nothing; every other project has to be trusted. The store
/// exists from then on, so this happens once.
fn previously_auto_started(state: &StateFile) -> BTreeSet<PathBuf> {
    let registered = extra_configs::entries();
    let mut dirs = BTreeSet::new();
    for daemon in state.daemons.values() {
        let daemon_dir = daemon.dir.as_deref().map(extra_configs::normalize);
        // The daemon's directory is its project's or, usually, one below it. A
        // `dir` elsewhere is found through the namespace registry.
        let above = daemon_dir.iter().flat_map(|dir| dir.ancestors());
        let named = registered
            .iter()
            .filter(|entry| entry.namespace == daemon.id.namespace())
            .map(|entry| entry.dir.as_path());
        for dir in above.chain(named) {
            if dir.to_str().is_none() || dirs.contains(dir) {
                continue;
            }
            let declares = project_configs(dir).iter().any(|path| {
                PitchforkToml::read(path).is_ok_and(|config| {
                    config
                        .daemons
                        .get(&daemon.id)
                        .is_some_and(|d| d.auto.contains(&PitchforkTomlAuto::Start))
                })
            });
            if declares {
                dirs.insert(dir.to_path_buf());
            }
        }
    }
    dirs
}

/// The project configuration files in `dir` itself, whoever wrote them.
fn project_configs(dir: &Path) -> Vec<PathBuf> {
    CONFIG_NAMES
        .iter()
        .map(|name| dir.join(name))
        .filter(|path| path.exists() && !is_global_config(path))
        .collect()
}

/// The configuration files in `dir` that need trust: those the user did not
/// register with `pitchfork config add` or name in `PITCHFORK_CONFIG`.
fn unregistered_configs(dir: &Path) -> Vec<PathBuf> {
    let configs = project_configs(dir);
    if configs.is_empty() {
        return configs;
    }
    let registered: Vec<PathBuf> = extra_configs::entries()
        .into_iter()
        .flat_map(|entry| entry.config)
        .map(|path| extra_configs::normalize(&path))
        .collect();
    configs
        .into_iter()
        .filter(|path| !registered.contains(&extra_configs::normalize(path)))
        .collect()
}

/// The directories from the filesystem root to `cwd` (normalized) that hold
/// project configuration needing trust.
pub fn projects_above(cwd: &Path) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = cwd
        .ancestors()
        .filter(|dir| !unregistered_configs(dir).is_empty())
        .map(Path::to_path_buf)
        .collect();
    dirs.reverse();
    dirs
}

/// The project directory a configuration file belongs to.
pub fn project_dir_of(config: &Path) -> Option<&Path> {
    let parent = config.parent()?;
    if is_dot_config_pitchfork(config) {
        parent.parent()
    } else {
        Some(parent)
    }
}

/// The directory in the main checkout that corresponds to `dir` in a linked
/// git worktree.
///
/// A worktree is the user's own checkout of a repository they already trust.
/// Its `.git` file alone does not show that, since an unpacked archive can
/// contain one naming any repository: the repository has to list the worktree
/// too.
fn main_checkout_counterpart(dir: &Path) -> Option<PathBuf> {
    let root = dir.ancestors().find(|dir| dir.join(".git").exists())?;
    let link = root.join(".git");
    if !link.is_file() {
        return None;
    }
    let content = std::fs::read_to_string(&link).ok()?;
    let target = content
        .lines()
        .find_map(|line| line.trim().strip_prefix("gitdir:"))?
        .trim();
    let admin = dunce::canonicalize(root.join(target)).ok()?;
    let pointer = |name: &str| {
        let content = std::fs::read_to_string(admin.join(name)).ok()?;
        dunce::canonicalize(admin.join(content.trim())).ok()
    };
    let common = pointer("commondir")?;
    let listed = admin.parent() == Some(common.join("worktrees").as_path())
        && pointer("gitdir")? == dunce::canonicalize(&link).ok()?;
    // The main checkout of any other layout, such as a bare repository, is
    // not known from here.
    if !listed || common.file_name()? != ".git" {
        return None;
    }
    let main = common.parent()?;
    let relative = dir.strip_prefix(root).ok()?;
    // Joining an empty path would add a trailing separator.
    Some(if relative.as_os_str().is_empty() {
        main.to_path_buf()
    } else {
        main.join(relative)
    })
}

/// What entering a directory may use.
#[derive(Debug, PartialEq)]
pub struct Gate {
    /// The directory whose configuration may be used: the one entered or, when
    /// a project there is not trusted, the one above the topmost such project.
    /// `None` when that project is the filesystem root.
    pub base: Option<PathBuf>,
    /// Projects that are not trusted, topmost first.
    pub untrusted: Vec<PathBuf>,
}

impl Gate {
    pub fn for_dir(cwd: &Path) -> Self {
        let normalized = extra_configs::normalize(cwd);
        let projects = projects_above(&normalized);
        if projects.is_empty() {
            return Self::open(cwd);
        }
        let store = TrustStore::load().unwrap_or_else(|e| {
            warn!("failed to load trusted projects, so none are trusted: {e}");
            TrustStore::default()
        });
        Self::new(cwd, projects, &store)
    }

    fn new(cwd: &Path, mut projects: Vec<PathBuf>, store: &TrustStore) -> Self {
        projects.retain(|dir| !store.trusts(dir));
        match projects.first() {
            None => Self::open(cwd),
            Some(top) => Self {
                base: top.parent().map(Path::to_path_buf),
                untrusted: projects,
            },
        }
    }

    fn open(cwd: &Path) -> Self {
        Self {
            base: Some(cwd.to_path_buf()),
            untrusted: vec![],
        }
    }

    pub fn is_open(&self) -> bool {
        self.untrusted.is_empty()
    }

    /// Whether `dir` is inside the topmost untrusted project.
    pub fn covers(&self, dir: &Path) -> bool {
        self.untrusted
            .first()
            .is_some_and(|top| extra_configs::normalize(dir).starts_with(top))
    }

    /// Continue in [`Self::base`], so that neither this process nor one it
    /// starts, such as the supervisor, takes settings from an untrusted project.
    pub fn apply(&mut self) {
        if self.is_open() {
            return;
        }
        // Read before the working directory changes: others take the directory
        // the command was run in from it.
        let _ = &*env::CWD;
        if let Some(base) = &self.base {
            if let Err(e) = std::env::set_current_dir(base) {
                warn!("failed to change to {}: {e}", display(base));
                self.base = None;
            } else {
                crate::settings::reload_settings_from(base);
            }
        }
    }

    /// The configuration that may be used.
    pub fn config(&self) -> Result<PitchforkToml> {
        match &self.base {
            Some(base) => PitchforkToml::all_merged_from(base),
            None => Ok(PitchforkToml::default()),
        }
    }

    /// Say how to trust the projects that kept daemons in `cwd` from starting.
    pub fn warn_if_withheld(&self, cwd: &Path, used: &PitchforkToml) {
        if self.is_open() {
            return;
        }
        let starts = |config: &PitchforkToml, id: &DaemonId| {
            config
                .daemons
                .get(id)
                .is_some_and(|d| d.auto.contains(&PitchforkTomlAuto::Start))
        };
        // A configuration that cannot be read may hold auto-start daemons.
        let withheld = PitchforkToml::all_merged_from(cwd).map_or(true, |all| {
            all.daemons
                .keys()
                .any(|id| starts(&all, id) && !starts(used, id))
        });
        if withheld {
            warn!("{}", untrusted_message(&self.untrusted));
        }
    }
}

fn untrusted_message(dirs: &[PathBuf]) -> String {
    let names = dirs.iter().map(|dir| display(dir)).collect::<Vec<_>>();
    let (subject, them) = match names.as_slice() {
        [_] => ("is", "it"),
        _ => ("are", "them"),
    };
    // A path with control characters, or not UTF-8, cannot be shown as
    // something to paste.
    let quoted: Option<Vec<_>> = dirs
        .iter()
        .map(|dir| {
            dir.to_str()
                .filter(|dir| !dir.contains(char::is_control))
                .map(shell_words::quote)
        })
        .collect();
    let how = match quoted {
        Some(quoted) => format!("run: pitchfork trust {}", quoted.join(" ")),
        None => "run `pitchfork trust` there".to_string(),
    };
    format!(
        "not starting daemons automatically: {} {subject} not trusted. To trust {them}, {how}",
        names.join(", ")
    )
}

/// `path` for a message, with control characters escaped: a directory name can
/// come from an archive or a repository.
pub fn display(path: &Path) -> String {
    path.display()
        .to_string()
        .chars()
        .flat_map(|c| {
            let escaped = c.is_control().then(|| c.escape_default());
            let plain = escaped.is_none().then_some(c);
            escaped.into_iter().flatten().chain(plain)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tempdir() -> (tempfile::TempDir, PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let path = extra_configs::normalize(tmp.path());
        (tmp, path)
    }

    fn project(dir: &Path) {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(
            dir.join("pitchfork.toml"),
            "[daemons.api]\nrun = \"true\"\nauto = [\"start\"]\n",
        )
        .unwrap();
    }

    fn store(dirs: &[&Path]) -> TrustStore {
        TrustStore {
            dirs: dirs.iter().map(|dir| dir.to_path_buf()).collect(),
        }
    }

    fn gate(cwd: &Path, store: &TrustStore) -> Gate {
        Gate::new(cwd, projects_above(cwd), store)
    }

    fn git(dir: &Path, args: &[&str]) {
        let output = std::process::Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(output.status.success(), "git {args:?}: {output:?}");
    }

    #[test]
    fn a_directory_without_projects_is_open() {
        let (_tmp, dir) = tempdir();
        assert!(gate(&dir, &store(&[])).is_open());
    }

    #[test]
    fn an_untrusted_project_leaves_the_directory_above_it() {
        let (_tmp, root) = tempdir();
        let repo = root.join("repo");
        project(&repo);
        std::fs::create_dir(repo.join("src")).unwrap();

        let gate_in_src = gate(&repo.join("src"), &store(&[]));
        assert_eq!(gate_in_src.base.as_deref(), Some(root.as_path()));
        assert_eq!(gate_in_src.untrusted, std::slice::from_ref(&repo));
        assert!(gate_in_src.covers(&repo) && !gate_in_src.covers(&root));

        assert_eq!(
            gate(&repo.join("src"), &store(&[&repo])).base,
            Some(repo.join("src"))
        );
    }

    #[test]
    fn trust_does_not_extend_to_projects_below() {
        let (_tmp, root) = tempdir();
        let child = root.join("vendor/child");
        project(&root);
        project(&child);

        let gate_in_child = gate(&child, &store(&[&root]));
        assert_eq!(gate_in_child.base, Some(root.join("vendor")));
        assert_eq!(gate_in_child.untrusted, std::slice::from_ref(&child));

        // An untrusted parent withholds a trusted child, whose configuration
        // is merged with the parent's.
        let gate_in_child = gate(&child, &store(&[&child]));
        assert_eq!(gate_in_child.base.as_deref(), root.parent());
        assert_eq!(gate_in_child.untrusted, [root]);
    }

    #[test]
    fn every_project_config_name_needs_trust() {
        for name in CONFIG_NAMES {
            let (_tmp, dir) = tempdir();
            let config = dir.join(name);
            std::fs::create_dir_all(config.parent().unwrap()).unwrap();
            std::fs::write(&config, "").unwrap();
            assert_eq!(
                gate(&dir, &store(&[])).untrusted,
                std::slice::from_ref(&dir),
                "{name}"
            );
            assert_eq!(project_dir_of(&config), Some(dir.as_path()), "{name}");
        }
    }

    #[test]
    fn a_worktree_shares_the_main_checkouts_trust() {
        let (_tmp, root) = tempdir();
        let main = root.join("main");
        project(&main);
        project(&main.join("pkg"));
        git(&main, &["init", "-q"]);
        git(&main, &["add", "."]);
        git(&main, &["commit", "-qm", "init"]);
        git(&main, &["worktree", "add", "-q", "../wt"]);
        let worktree = root.join("wt");

        assert!(store(&[&main]).trusts(&worktree));
        assert!(!store(&[&main]).trusts(&worktree.join("pkg")));
        assert!(store(&[&main.join("pkg")]).trusts(&worktree.join("pkg")));
        assert!(!store(&[]).trusts(&worktree));
        assert!(!store(&[&worktree]).trusts(&main));
    }

    #[test]
    fn a_git_file_cannot_claim_another_repositorys_trust() {
        let (_tmp, root) = tempdir();
        let main = root.join("main");
        project(&main);
        git(&main, &["init", "-q"]);
        git(&main, &["add", "."]);
        git(&main, &["commit", "-qm", "init"]);
        git(&main, &["worktree", "add", "-q", "../wt"]);

        let forged = root.join("forged");
        project(&forged);
        std::fs::copy(root.join("wt/.git"), forged.join(".git")).unwrap();
        assert!(!store(&[&main]).trusts(&forged));

        // Nor by bringing its own administrative directory.
        let admin = forged.join("worktrees/x");
        std::fs::create_dir_all(&admin).unwrap();
        std::fs::write(forged.join(".git"), "gitdir: worktrees/x\n").unwrap();
        std::fs::write(admin.join("gitdir"), "../../.git\n").unwrap();
        std::fs::write(admin.join("commondir"), main.join(".git").to_str().unwrap()).unwrap();
        assert!(!store(&[&main]).trusts(&forged));
    }

    #[test]
    fn the_store_is_seeded_once() {
        let (_tmp, dir) = tempdir();
        let path = dir.join("state/trusted.toml");
        std::fs::create_dir(dir.join("state")).unwrap();
        let seeded = TrustStore::load_from(&path, || Ok([dir.clone()].into())).unwrap();
        assert_eq!(seeded, store(&[&dir]));
        let again = TrustStore::load_from(&path, || panic!("seeded twice")).unwrap();
        assert_eq!(again, seeded);
    }

    #[test]
    fn an_unreadable_store_is_an_error() {
        let (_tmp, dir) = tempdir();
        let path = dir.join("trusted.toml");
        std::fs::write(&path, "dirs = 1").unwrap();
        assert!(TrustStore::load_from(&path, || panic!("seeded")).is_err());
    }

    #[test]
    fn projects_that_auto_started_before_the_upgrade_are_seeded() {
        let (_tmp, root) = tempdir();
        let used = root.join("used");
        project(&used);
        project(&root.join("other"));
        let manual = root.join("manual");
        std::fs::create_dir(&manual).unwrap();
        std::fs::write(
            manual.join("pitchfork.toml"),
            "[daemons.api]\nrun = \"true\"\n",
        )
        .unwrap();

        let mut state = StateFile::new(root.join("state.toml"));
        for name in ["used", "manual", "gone"] {
            let id = DaemonId::parse(&format!("{name}/api")).unwrap();
            let daemon = crate::daemon::Daemon {
                id: id.clone(),
                dir: Some(root.join(name).join("sub")),
                ..Default::default()
            };
            state.daemons.insert(id, daemon);
        }
        assert_eq!(previously_auto_started(&state), [used].into());
    }

    #[test]
    fn the_message_names_the_command() {
        assert_eq!(
            untrusted_message(&["/a b".into()]),
            "not starting daemons automatically: /a b is not trusted. \
             To trust it, run: pitchfork trust '/a b'"
        );
        assert_eq!(
            untrusted_message(&["/a".into(), "/a/b".into()]),
            "not starting daemons automatically: /a, /a/b are not trusted. \
             To trust them, run: pitchfork trust /a /a/b"
        );
        let hostile = untrusted_message(&["/a\u{1b}[2J\nb".into()]);
        assert!(!hostile.contains(char::is_control), "{hostile:?}");
        assert!(hostile.ends_with("run `pitchfork trust` there"));
    }
}
