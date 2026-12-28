use crate::Result;
use crate::budget::join::{self, Joined, MachineLease, Waiting};
use crate::config_types::MemoryLimit;
use crate::ipc::client::IpcClient;
use crate::resources::{ResourceRequest, format_bytes, format_cores};
use miette::{IntoDiagnostic, bail};
use std::pin::Pin;
use std::time::Duration;

/// Run a command in the foreground once resources are free
#[derive(Debug, usage_rs::Args)]
#[usage(
    verbatim_doc_comment,
    long_about = "\
Run a command in the foreground once resources are free

Reserves CPU cores and memory from the supervisor's budget
(`settings.supervisor.resources`), waits while they are in use by daemons or by
other `pitchfork exec` commands, then runs the command here. Its output, input,
signals and exit status are its own; pitchfork only decides when it starts.

The reservation is released when the command exits, or by the supervisor if
this process dies first. Reservations are admitted in the order they were made.
A reservation does not limit what the command uses.

Examples:

    pitchfork exec --cpu 8 -- bun run test
                                  Wait for 8 free cores, then run the tests
    pitchfork exec --cpu 4 --memory 8GB -- cargo build
                                  Reserve both cores and memory
    pitchfork exec --name wt2/app-tests --cpu 8 -- bun run test:app
                                  Reserve under a name shown by pitchfork resources
    pitchfork resources           Show the budget and who holds it"
)]
pub struct Exec {
    /// CPU cores to reserve (e.g. 8, 0.5)
    #[usage(long)]
    cpu: Option<f64>,
    /// Memory to reserve (e.g. 8GB, 512MiB)
    #[usage(long)]
    memory: Option<String>,
    /// Do not report waiting for resources on stderr
    #[usage(short, long)]
    quiet: bool,
    /// Name shown in `pitchfork resources` and the TUI instead of the command line
    #[usage(long)]
    name: Option<String>,
    /// Command and arguments to run (after --)
    #[usage(double_dash = "required")]
    command: Vec<String>,
}

impl Exec {
    pub async fn run(&self) -> Result<()> {
        let Some((program, args)) = self.command.split_first() else {
            bail!("exec requires a command to run after --");
        };
        let request = self.request()?;

        // Reserving nothing needs no supervisor.
        let (reservation, share) = if request.is_empty() {
            (None, None)
        } else {
            let ipc = IpcClient::connect(true).await?;
            // One listener for the whole wait, the pauses between requests
            // included: a Ctrl+C arriving while none is listening would be
            // lost, and the command would start after all.
            let interrupted = tokio::signal::ctrl_c();
            tokio::pin!(interrupted);
            let Some(lease) = self.reserve(&ipc, request, interrupted.as_mut()).await? else {
                // Interrupted while waiting.
                std::process::exit(130);
            };
            // Always second: with one order everywhere, no two commands can
            // each hold what the other waits for.
            let Ok(share) = self.join_machine(request, interrupted).await else {
                Self::withdraw(Some(lease)).await;
                // Ends the request to the machine's budget as well.
                std::process::exit(130);
            };
            (Some((ipc, lease)), share)
        };

        let status = run_child(program, args, |pid| {
            // From here on the share is the command's: it keeps it even if
            // this process is killed, for as long as it runs.
            if let Some(share) = &share {
                share.hand_over(pid);
            }
        })
        .await;

        if let Some(share) = share {
            let _ = tokio::task::spawn_blocking(move || share.release()).await;
        }

        if let Some((ipc, lease)) = &reservation
            && let Err(e) = ipc.release_resources(*lease).await
        {
            // The supervisor frees it anyway once this process exits.
            debug!("failed to release resource reservation {lease}: {e}");
        }

        let status = status?;
        std::process::exit(exit_code(&status));
    }

    fn request(&self) -> Result<ResourceRequest> {
        let cpu = match self.cpu {
            Some(cpu) if !cpu.is_finite() || cpu < 0.0 => {
                bail!("--cpu must be a non-negative number of cores, got {cpu}");
            }
            Some(cpu) => cpu,
            None => 0.0,
        };
        let memory = match self.memory.as_deref().map(str::trim) {
            Some(text) if !text.is_empty() => {
                text.parse::<MemoryLimit>()
                    .map_err(|e| miette::miette!("invalid --memory {text:?}: {e}"))?
                    .0
            }
            _ => 0,
        };
        Ok(ResourceRequest { cpu, memory })
    }

    /// Ask the supervisor for `request` and wait until it is granted.
    /// Returns `None` if interrupted while waiting, with the reservation
    /// withdrawn.
    async fn reserve(
        &self,
        ipc: &IpcClient,
        request: ResourceRequest,
        mut interrupted: Pin<&mut impl Future<Output = std::io::Result<()>>>,
    ) -> Result<Option<u64>> {
        let pid = std::process::id();
        let label = shell_words::join(&self.command);
        let name = self
            .name
            .as_deref()
            .map(str::trim)
            .filter(|n| !n.is_empty())
            .map(str::to_string);
        if self.name.as_deref().is_some_and(|n| n.trim().is_empty()) {
            bail!("--name must not be empty");
        }
        let mut lease = None;
        let mut reported_ahead = None;
        loop {
            let ask = ipc.acquire_resources(lease, pid, label.clone(), name.clone(), request);
            // Biased, interrupt first: when it and the answer are both
            // ready, the interrupt wins and the command does not start.
            let answer = tokio::select! {
                biased;
                _ = &mut interrupted => {
                    Self::withdraw(lease).await;
                    return Ok(None);
                }
                answer = ask => answer?,
            };
            match answer {
                (granted, None) => {
                    if reported_ahead.is_some() && !self.quiet {
                        eprintln!("pitchfork: reserved {}, starting", describe(request));
                    }
                    return Ok(Some(granted));
                }
                (queued, Some(ahead)) => {
                    lease = Some(queued);
                    if reported_ahead != Some(ahead) && !self.quiet {
                        eprintln!(
                            "pitchfork: waiting for {} ({})",
                            describe(request),
                            place(ahead)
                        );
                    }
                    reported_ahead = Some(ahead);
                    // The supervisor already waited before answering; a short
                    // pause keeps a misbehaving one from being spun on.
                    tokio::select! {
                        biased;
                        _ = &mut interrupted => {
                            Self::withdraw(lease).await;
                            return Ok(None);
                        }
                        _ = tokio::time::sleep(Duration::from_millis(50)) => {}
                    }
                }
            }
        }
    }

    /// Wait for a share of the budget all accounts on this machine have in
    /// common, if there is one. `Ok(None)` if the command runs without, and
    /// an error if interrupted.
    async fn join_machine(
        &self,
        request: ResourceRequest,
        interrupted: Pin<&mut impl Future<Output = std::io::Result<()>>>,
    ) -> std::result::Result<Option<MachineLease>, Interrupted> {
        if !join::installed() {
            return Ok(None);
        }
        let label = match &self.name {
            Some(name) => name.trim().to_string(),
            None => shell_words::join(&self.command),
        };
        let quiet = self.quiet;
        let wait = tokio::task::spawn_blocking(move || {
            let mut reported = None;
            let mut waited = false;
            let joined = join::acquire(
                &label,
                request.into(),
                std::process::id(),
                || false,
                |on| {
                    waited = true;
                    let status = match on {
                        Waiting::InLine(status) => status,
                        Waiting::Full(why) => {
                            if !quiet {
                                eprintln!(
                                    "pitchfork: waiting to join this machine's shared budget: {why}"
                                );
                            }
                            return;
                        }
                    };
                    if !quiet && reported != status.ahead {
                        eprintln!(
                            "pitchfork: waiting for {} of this machine's shared budget ({})",
                            describe(status.amount.into()),
                            place(status.ahead.unwrap_or(0))
                        );
                    }
                    reported = status.ahead;
                },
            );
            (joined, waited)
        });
        let (joined, waited) = tokio::select! {
            biased;
            _ = interrupted => return Err(Interrupted),
            result = wait => match result {
                Ok(result) => result,
                Err(e) => {
                    warn!("waiting for the machine's shared budget failed: {e}");
                    return Ok(None);
                }
            },
        };
        match joined {
            Joined::Granted(share) => {
                let granted = ResourceRequest::from(share.amount());
                if !quiet && granted != request {
                    eprintln!(
                        "pitchfork: reserved {} of this machine's shared budget, the most one account may hold, starting",
                        describe(granted)
                    );
                } else if !quiet && waited {
                    eprintln!("pitchfork: reserved {}, starting", describe(granted));
                }
                Ok(Some(share))
            }
            Joined::Without(e) => {
                if !quiet {
                    eprintln!("pitchfork: {e}; using only this account's budget");
                }
                Ok(None)
            }
            Joined::Cancelled => Err(Interrupted),
        }
    }

    /// Withdraw a reservation on interrupt. The interrupted request's answer
    /// may still be on its way over the original connection, so this uses
    /// one of its own. If that fails, or the first answer never came, the
    /// supervisor drops the reservation once this process has exited.
    async fn withdraw(lease: Option<u64>) {
        if let Some(lease) = lease
            && let Ok(fresh) = IpcClient::connect(false).await
        {
            let _ = fresh.release_resources(lease).await;
        }
    }
}

struct Interrupted;

fn place(ahead: usize) -> String {
    match ahead {
        0 => "next in line".to_string(),
        1 => "1 reservation ahead".to_string(),
        n => format!("{n} reservations ahead"),
    }
}

fn describe(request: ResourceRequest) -> String {
    let mut parts = Vec::new();
    if request.cpu > 0.0 {
        let cores = format_cores(request.cpu);
        let unit = if request.cpu == 1.0 { "core" } else { "cores" };
        parts.push(format!("{cores} {unit}"));
    }
    if request.memory > 0 {
        parts.push(format!("{} of memory", format_bytes(request.memory)));
    }
    parts.join(" and ")
}

/// Run the command with this process's stdio, passing on the signals that
/// are meant for it, and return how it ended.
async fn run_child(
    program: &str,
    args: &[String],
    started: impl FnOnce(u32),
) -> Result<std::process::ExitStatus> {
    let mut child = tokio::process::Command::new(program)
        .args(args)
        .spawn()
        .map_err(|e| miette::miette!("failed to run {program}: {e}"))?;
    if let Some(pid) = child.id() {
        started(pid);
    }

    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        // TERM and HUP are passed on. INT and QUIT from the terminal (Ctrl+C,
        // Ctrl+\) already reach the whole foreground process group, the
        // command included, so passing them on would deliver them twice;
        // this process only has to outlive the command. The sender cannot be
        // told apart, so they are passed on only when this process is not in
        // its controlling terminal's foreground group (no terminal, or a
        // background job), where they cannot have come from the terminal.
        // The controlling terminal, not stdin, which may be redirected.
        let mut int = signal(SignalKind::interrupt()).into_diagnostic()?;
        let mut term = signal(SignalKind::terminate()).into_diagnostic()?;
        let mut hup = signal(SignalKind::hangup()).into_diagnostic()?;
        let mut quit = signal(SignalKind::quit()).into_diagnostic()?;
        let pid = child.id();
        let forward = |sig: libc::c_int| {
            if let Some(pid) = pid {
                // SAFETY: plain kill(2) on the child we spawned and have
                // not yet reaped, so its PID cannot have been reused.
                unsafe {
                    libc::kill(pid as libc::pid_t, sig);
                }
            }
        };
        let from_terminal = || {
            use std::os::fd::AsRawFd;
            // No controlling terminal: the signal was sent to this process.
            let Ok(tty) = std::fs::File::open("/dev/tty") else {
                return false;
            };
            // SAFETY: tcgetpgrp(3) and getpgrp(2) only read process state,
            // and `tty` is an open descriptor for the call's duration.
            unsafe { libc::tcgetpgrp(tty.as_raw_fd()) == libc::getpgrp() }
        };
        loop {
            tokio::select! {
                status = child.wait() => return status.into_diagnostic(),
                _ = int.recv() => if !from_terminal() { forward(libc::SIGINT) },
                _ = term.recv() => forward(libc::SIGTERM),
                _ = hup.recv() => forward(libc::SIGHUP),
                _ = quit.recv() => if !from_terminal() { forward(libc::SIGQUIT) },
            }
        }
    }

    #[cfg(not(unix))]
    {
        // Ctrl+C reaches every process on the console; outlive the command.
        loop {
            tokio::select! {
                status = child.wait() => return status.into_diagnostic(),
                _ = tokio::signal::ctrl_c() => {}
            }
        }
    }
}

/// The exit code a shell would report for `status`: the command's own, or
/// 128 plus the signal that ended it.
fn exit_code(status: &std::process::ExitStatus) -> i32 {
    if let Some(code) = status.code() {
        return code;
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(signal) = status.signal() {
            return 128 + signal;
        }
    }
    1
}

#[cfg(test)]
mod tests {
    use super::*;

    fn exec(cpu: Option<f64>, memory: Option<&str>) -> Exec {
        Exec {
            cpu,
            memory: memory.map(str::to_string),
            quiet: false,
            name: None,
            command: vec!["true".to_string()],
        }
    }

    #[test]
    fn the_request_comes_from_the_flags() {
        let r = exec(Some(8.0), Some("8GB")).request().unwrap();
        assert_eq!(r.cpu, 8.0);
        assert_eq!(r.memory, 8_000_000_000);
        assert!(exec(None, None).request().unwrap().is_empty());
    }

    #[test]
    fn invalid_flags_are_rejected() {
        assert!(exec(Some(-1.0), None).request().is_err());
        assert!(exec(None, Some("lots")).request().is_err());
    }

    #[test]
    fn waiting_messages_name_what_is_reserved() {
        assert_eq!(
            describe(ResourceRequest {
                cpu: 1.0,
                memory: 0
            }),
            "1 core"
        );
        assert_eq!(
            describe(ResourceRequest {
                cpu: 8.0,
                memory: 8_000_000_000
            }),
            format!("8 cores and {} of memory", format_bytes(8_000_000_000))
        );
    }
}
