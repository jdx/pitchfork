use crate::Result;
use crate::settings::settings;
#[cfg(windows)]
use crate::shell::HideConsoleWindow;
use miette::IntoDiagnostic;
use once_cell::sync::Lazy;
use std::collections::HashMap;
#[cfg(target_os = "linux")]
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use sysinfo::ProcessesToUpdate;
#[cfg(windows)]
use windows_sys::Win32::Foundation::{CloseHandle, FILETIME, HANDLE};
#[cfg(windows)]
use windows_sys::Win32::System::Threading::{
    GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
};

/// Map from parent PID to its child PIDs.
type ParentToChildren = HashMap<u32, Vec<u32>>;

/// Map from PID to process name and optional executable path.
type ProcessNames = HashMap<u32, (String, Option<String>)>;

/// How often a full process-table refresh may run. High-frequency callers
/// (web API polling, TUI frames) share one full scan instead of each paying
/// the ~40ms /proc walk on every call. Targeted `refresh_pids` calls are not
/// throttled. sysinfo's `cpu_usage()` is a delta between refreshes, so a
/// longer window also smooths the reported CPU%.
const FULL_REFRESH_INTERVAL: Duration = Duration::from_secs(5);

pub struct Procs {
    system: Mutex<sysinfo::System>,
    /// When the last full process-table refresh ran. `None` until the first
    /// refresh forces the initial scan (the table starts empty).
    last_full_refresh: Mutex<Option<Instant>>,
}

pub static PROCS: Lazy<Procs> = Lazy::new(Procs::new);

/// How long a process-group kill waits, after its SIGKILL, for the group to be
/// gone before reporting it stuck. Part of the longest a daemon's stop takes.
pub const PROCESS_GROUP_SIGKILL_WAIT: std::time::Duration = std::time::Duration::from_secs(2);

/// How long a Windows stop waits, after terminating a daemon's job, for the
/// processes in it to finish exiting and release what they hold. Part of the
/// longest a daemon's stop takes; nothing waits for it elsewhere.
pub const JOB_EXIT_WAIT: std::time::Duration = if cfg!(windows) {
    std::time::Duration::from_secs(5)
} else {
    std::time::Duration::ZERO
};

impl Default for Procs {
    fn default() -> Self {
        Self::new()
    }
}

impl Procs {
    pub fn new() -> Self {
        // IMPORTANT: Do NOT call refresh_processes() or System::new_all() here.
        //
        // Both refresh the state of every process in the system, which takes
        // ~500ms on a typical machine. Since PROCS is a Lazy static, the first
        // access triggers this constructor — and `pitchfork cd` (which only
        // needs to check if the supervisor PID is alive) would block for that
        // duration on every directory change.
        //
        // See https://github.com/jdx/pitchfork/discussions/439
        //
        // Callers that need process info must call refresh_pids() (for specific
        // PIDs) or refresh_processes() (for full-system stats) explicitly.
        Self {
            // `System::new()` is fallible only for the sake of unsupported
            // platforms; it does not touch the OS on the ones we build for.
            system: Mutex::new(
                sysinfo::System::new().expect("sysinfo is supported on this platform"),
            ),
            last_full_refresh: Mutex::new(None),
        }
    }

    fn lock_system(&self) -> std::sync::MutexGuard<'_, sysinfo::System> {
        self.system.lock().unwrap_or_else(|poisoned| {
            warn!("System mutex was poisoned, recovering");
            poisoned.into_inner()
        })
    }

    pub fn title(&self, pid: u32) -> Option<String> {
        self.lock_system()
            .process(sysinfo::Pid::from_u32(pid))
            .map(|p| p.name().to_string_lossy().to_string())
    }

    /// Time the system booted, in seconds since the epoch.
    ///
    /// Constant for the lifetime of a boot, so recording it alongside a
    /// daemon's PID makes it possible to tell later whether that record
    /// belongs to the current boot. Note this is *not* comparable with
    /// `start_time`, whose units are platform-specific.
    ///
    /// Returns 0 if the OS cannot report it. That never matches a real boot
    /// time, so a record is treated as belonging to another boot, which is the
    /// safe direction.
    pub fn boot_time(&self) -> u64 {
        sysinfo::System::boot_time().unwrap_or_else(|err| {
            warn!("could not read the system boot time: {err}");
            0
        })
    }

    /// High-resolution kernel start token for the process.
    ///
    /// Combined with the PID this forms a stable identity for the lifetime of a
    /// process. Unlike sysinfo's seconds-since-epoch value, this preserves the
    /// native platform resolution so same-second PID reuse cannot compare equal.
    pub fn start_time(&self, pid: u32) -> Option<u64> {
        process_start_token(pid)
    }

    #[cfg(not(windows))]
    fn start_time_matches(&self, pid: u32, expected: u64) -> bool {
        self.start_time(pid) == Some(expected)
    }

    pub fn is_running(&self, pid: u32) -> bool {
        // Use kill(pid, 0) on Unix for an O(1) liveness check that does not
        // depend on the process cache being populated. This avoids the need
        // for a full process refresh just to check a single PID.
        // ESRCH = process does not exist; EPERM = process exists but owned
        // by another user (still "running" from our perspective).
        #[cfg(unix)]
        {
            unsafe {
                if libc::kill(pid as i32, 0) == 0 {
                    return true;
                }
                std::io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH)
            }
        }
        #[cfg(not(unix))]
        {
            self.refresh_pids(&[pid]);
            self.lock_system()
                .process(sysinfo::Pid::from_u32(pid))
                .is_some()
        }
    }

    /// Walk the cached process snapshot to find all descendant PIDs.
    /// Kept for diagnostics/status display; no longer used in the kill path.
    #[allow(dead_code)]
    pub fn all_children(&self, pid: u32) -> Vec<u32> {
        let system = self.lock_system();
        let mut children_map: ParentToChildren = HashMap::new();
        for (child_pid, process) in system.processes() {
            if let Some(parent) = process.parent() {
                children_map
                    .entry(parent.as_u32())
                    .or_default()
                    .push(child_pid.as_u32());
            }
        }
        drop(system);
        descendant_pids(pid, &children_map)
    }
    /// Collect minimal process tree information in a single lock.
    ///
    /// Returns a map of parent PID → child PIDs and a map of PID → (name, exe).
    /// This avoids repeated mutex locking when traversing deep trees.
    pub fn collect_process_tree_info(&self) -> (ParentToChildren, ProcessNames) {
        let system = self.lock_system();
        let all = system.processes();
        let mut parent_to_children: ParentToChildren = HashMap::new();
        let mut process_info: ProcessNames = HashMap::new();

        for (pid, proc) in all {
            let pid_u32 = pid.as_u32();
            process_info.insert(
                pid_u32,
                (
                    proc.name().to_string_lossy().to_string(),
                    proc.exe().map(|e| e.to_string_lossy().to_string()),
                ),
            );

            if let Some(ppid) = proc.parent() {
                parent_to_children
                    .entry(ppid.as_u32())
                    .or_default()
                    .push(pid_u32);
            }
        }

        (parent_to_children, process_info)
    }
    pub async fn kill_process_group_async(
        &self,
        pid: u32,
        stop_signal: i32,
        stop_timeout: Option<std::time::Duration>,
    ) -> Result<bool> {
        tokio::task::spawn_blocking(move || {
            PROCS.kill_process_group(pid, stop_signal, stop_timeout, None)
        })
        .await
        .into_diagnostic()?
    }

    /// Kill a process group only while its leader still has `expected_start_time`.
    ///
    /// Identity is refreshed inside the blocking kill operation, immediately
    /// before signaling. Linux holds a pidfd and Windows holds an open process
    /// handle across termination so the validated PID cannot be recycled.
    /// Unix platforms without a durable process handle re-verify the start
    /// time inside the blocking operation, right before the signal — the
    /// same check-then-signal atomicity tokio affords in one closure. Pass
    /// `None` to fail closed (refuse to signal anything).
    pub async fn kill_process_group_if_start_time_matches_async(
        &self,
        pid: u32,
        expected_start_time: Option<u64>,
        stop_signal: i32,
        stop_timeout: Option<std::time::Duration>,
    ) -> Result<bool> {
        let Some(expected_start_time) = expected_start_time else {
            warn!(
                "no recorded start time for pid {pid}; refusing to signal it (identity cannot be bound to a process generation)"
            );
            return Ok(false);
        };
        tokio::task::spawn_blocking(move || {
            PROCS.kill_process_group(pid, stop_signal, stop_timeout, Some(expected_start_time))
        })
        .await
        .into_diagnostic()?
    }

    /// Kill a single process only if it is still the generation identified by
    /// `expected_start_time`.
    ///
    /// This is the single-process counterpart of
    /// [`Self::kill_process_group_if_start_time_matches_async`], for processes
    /// that are not session leaders (the supervisor itself is started in the
    /// caller's session, so signalling its group would hit the caller's shell).
    /// A recorded PID whose process is gone may have been handed to an
    /// unrelated process, e.g. after a reboot, so the kill refuses when the
    /// live start time differs from the recorded one. Returns `Ok(false)` when
    /// nothing was signalled.
    ///
    /// On Linux the identity check binds a pidfd to the expected generation
    /// and every signal is sent through that pidfd, so a PID recycled after
    /// the check can never be reached: the pidfd keeps referring to the dead
    /// generation and the kernel answers `ESRCH`. Windows holds an open
    /// process handle for the same effect. Other Unix platforms re-verify
    /// immediately before signalling, leaving a window no wider than the
    /// daemon kill path has there.
    pub async fn kill_if_start_time_matches_async(
        &self,
        pid: u32,
        expected_start_time: Option<u64>,
        stop_signal: i32,
        stop_timeout: Option<std::time::Duration>,
    ) -> Result<bool> {
        let Some(expected_start_time) = expected_start_time else {
            warn!(
                "no recorded start time for pid {pid}; refusing to signal it (identity cannot be bound to a process generation)"
            );
            return Ok(false);
        };
        tokio::task::spawn_blocking(move || {
            PROCS.kill_if_start_time_matches(pid, expected_start_time, stop_signal, stop_timeout)
        })
        .await
        .into_diagnostic()?
    }

    #[cfg(target_os = "linux")]
    fn kill_if_start_time_matches(
        &self,
        pid: u32,
        expected_start_time: u64,
        stop_signal: i32,
        stop_timeout: Option<std::time::Duration>,
    ) -> Result<bool> {
        let pidfd = match open_pidfd(pid) {
            Ok(pidfd) => pidfd,
            Err(err) if err.raw_os_error() == Some(libc::ESRCH) => {
                debug!("process {pid} no longer exists");
                return Ok(false);
            }
            Err(err) => {
                return Err(miette::miette!(
                    "cannot securely identify process {pid}: {err}"
                ));
            }
        };
        // The pidfd refers to whichever process owned the PID when it was
        // opened. Checking the start token now proves that is the expected
        // generation; from here on only the pidfd is signalled, never the
        // number, so a later recycle of the PID cannot be reached.
        if !self.verify_start_time_before_signal(pid, expected_start_time)? {
            return Ok(false);
        }
        let target = [(pid, pidfd)];
        let signal_name = signal_name(stop_signal);
        debug!("sending {signal_name} to pinned process {pid}");
        signal_pidfds(&target, stop_signal, signal_name)?;

        // Same polling schedule as `kill`: fast checks first, then 50ms steps
        // for the rest of the stop timeout, then SIGKILL.
        let stop_timeout = stop_timeout.unwrap_or_else(|| settings().supervisor_stop_timeout());
        let fast_ms = 10u64;
        let slow_ms = 50u64;
        let total_ms = stop_timeout.as_millis().max(1) as u64;
        let fast_count = ((total_ms / fast_ms) as usize).min(10);
        let fast_total_ms = fast_ms * fast_count as u64;
        let slow_count = (total_ms.saturating_sub(fast_total_ms) / slow_ms) as usize;
        for i in 0..fast_count {
            std::thread::sleep(std::time::Duration::from_millis(fast_ms));
            if !pidfd_is_running(&target[0].1) {
                debug!(
                    "process {pid} terminated after {signal_name} ({} ms)",
                    (i + 1) as u64 * fast_ms
                );
                return Ok(true);
            }
        }
        for i in 0..slow_count {
            std::thread::sleep(std::time::Duration::from_millis(slow_ms));
            if !pidfd_is_running(&target[0].1) {
                debug!(
                    "process {pid} terminated after {signal_name} ({} ms)",
                    fast_total_ms + (i + 1) as u64 * slow_ms
                );
                return Ok(true);
            }
        }

        warn!(
            "process {pid} did not respond to {signal_name} after {}ms, sending SIGKILL",
            stop_timeout.as_millis()
        );
        signal_pidfds(&target, libc::SIGKILL, "SIGKILL")?;
        // Brief wait for SIGKILL to take effect
        std::thread::sleep(std::time::Duration::from_millis(100));
        Ok(true)
    }

    #[cfg(not(target_os = "linux"))]
    fn kill_if_start_time_matches(
        &self,
        pid: u32,
        expected_start_time: u64,
        stop_signal: i32,
        stop_timeout: Option<std::time::Duration>,
    ) -> Result<bool> {
        // An open handle keeps the Windows process object, and with it the
        // PID, from being recycled until the handle is closed, so the
        // identity verified below still holds for the taskkill in `kill`.
        #[cfg(windows)]
        let _pin = open_process_handle(pid).ok();

        if !self.verify_start_time_before_signal(pid, expected_start_time)? {
            return Ok(false);
        }
        self.kill(pid, stop_signal, stop_timeout, Some(expected_start_time))
    }

    /// Confirm that `pid` is still the generation `expected_start_time`
    /// describes, immediately before it is signalled.
    ///
    /// Three answers are possible and callers must not conflate them:
    /// `Ok(true)` when the token matches; `Ok(false)` when the process is
    /// gone or a different generation now owns the PID, meaning there is
    /// nothing of ours left to signal; and `Err` when the process is alive
    /// but its token cannot be read. The last case is *not* proof of
    /// termination — treating it as such would let `supervisor stop` drop
    /// the record of a supervisor that keeps running — so it is reported as
    /// a failure and the record is left alone.
    fn verify_start_time_before_signal(&self, pid: u32, expected_start_time: u64) -> Result<bool> {
        match self.start_time(pid) {
            Some(current) if current == expected_start_time => Ok(true),
            Some(current) => {
                warn!(
                    "pid {pid} is not the recorded process (start time {current}, expected {expected_start_time}); not signalling it"
                );
                Ok(false)
            }
            None if self.is_running(pid) => Err(miette::miette!(
                "cannot verify the identity of pid {pid}: its start time is unreadable; not signalling it"
            )),
            None => {
                debug!("process {pid} no longer exists");
                Ok(false)
            }
        }
    }

    /// Kill an entire process group with graceful shutdown strategy:
    /// 1. Send the configured stop signal to the process group (-pgid) and
    ///    wait up to the stop timeout for the WHOLE group to exit
    /// 2. If any processes remain, send SIGKILL to the group and verify
    ///
    /// Since daemons are spawned with setsid(), the daemon PID == PGID,
    /// so this atomically signals all descendant processes.
    ///
    /// The stop timeout is the graceful-shutdown budget for the entire group
    /// (like systemd's TimeoutStopSec for a cgroup): members that are still
    /// alive when it expires are SIGKILLed. Daemons whose teardown legitimately
    /// takes longer (e.g. draining connections, stopping containers) should
    /// raise `stop_signal.timeout` rather than rely on outliving the budget.
    ///
    /// Returns `Err` if the signal could not be sent (e.g. permission denied)
    /// or if group members survived even SIGKILL (uninterruptible sleep).
    #[cfg(unix)]
    fn kill_process_group(
        &self,
        pid: u32,
        stop_signal: i32,
        stop_timeout: Option<std::time::Duration>,
        expected_start_time: Option<u64>,
    ) -> Result<bool> {
        let pgid = pid as i32;
        let signal_name = signal_name(stop_signal);

        #[cfg(target_os = "linux")]
        if let Some(expected) = expected_start_time {
            return self.kill_process_group_with_pidfds(pid, expected, stop_signal, stop_timeout);
        }

        // A start-time check alone cannot prevent the numeric PID/PGID from
        // being recycled before killpg. Linux closes that race with a pidfd.
        // Other Unix platforms have no durable process handle, so they do the
        // next best thing: re-read the start time fresh from the kernel here,
        // inside the blocking operation and immediately before the signal, so
        // the check-to-signal gap is just the adjacency of two syscalls in one
        // thread — no await, no scheduler boundary. For that gap to matter, the
        // kernel would have to wrap the entire sequential PID space (XNU
        // allocates monotonically from lastpid and refuses IDs still in use as
        // a proc, pgrp, or session) and hand the exact PGID to a new group
        // leader between the two syscalls, which is not reachable in practice.
        #[cfg(not(target_os = "linux"))]
        if let Some(expected) = expected_start_time
            && !self.start_time_matches(pid, expected)
        {
            debug!("process {pid} identity changed before killpg; refusing to signal it");
            return Ok(false);
        }

        debug!("killing process group {pgid} with {signal_name}");

        // Send the stop signal to the entire process group.
        // killpg sends to all processes in the group atomically.
        // We intentionally skip the zombie check here because the leader may be
        // a zombie while children in the group are still running.
        let ret = unsafe { libc::killpg(pgid, stop_signal) };
        if ret == -1 {
            let err = std::io::Error::last_os_error();
            if err.raw_os_error() == Some(libc::ESRCH) {
                debug!("process group {pgid} no longer exists");
                return Ok(false);
            }
            if err.raw_os_error() == Some(libc::EPERM) {
                return Err(miette::miette!(
                    "failed to send {signal_name} to process group {pgid}: permission denied"
                ));
            }
            warn!("failed to send {signal_name} to process group {pgid}: {err}");
        }

        // Wait for graceful shutdown: fast initial check then slower polling.
        // Per-daemon timeout overrides the global setting.
        //
        // The wait must cover the ENTIRE group, not just the leader. The leader
        // is often a thin shell (`sh -c ...`) that dies within milliseconds of
        // the signal while its children are still shutting down gracefully
        // (e.g. `docker compose up` waiting for its container to stop).
        // Returning as soon as the leader dies lets a force-restart spawn a
        // replacement that collides with the still-terminating old instance.
        let stop_timeout = stop_timeout.unwrap_or_else(|| settings().supervisor_stop_timeout());
        let fast_ms = 10u64;
        let slow_ms = 50u64;
        let total_ms = stop_timeout.as_millis().max(1) as u64;
        let fast_count = ((total_ms / fast_ms) as usize).min(10);
        let fast_total_ms = fast_ms * fast_count as u64;
        let remaining_ms = total_ms.saturating_sub(fast_total_ms);
        let slow_count = (remaining_ms / slow_ms) as usize;

        let fast_checks =
            std::iter::repeat_n(std::time::Duration::from_millis(fast_ms), fast_count);
        let slow_checks =
            std::iter::repeat_n(std::time::Duration::from_millis(slow_ms), slow_count);
        let mut elapsed_ms = 0u64;

        for sleep_duration in fast_checks.chain(slow_checks) {
            std::thread::sleep(sleep_duration);
            elapsed_ms += sleep_duration.as_millis() as u64;
            if process_group_terminated(pgid) {
                debug!("process group {pgid} terminated after {signal_name} ({elapsed_ms} ms)",);
                return Ok(true);
            }
        }

        // SIGKILL the entire process group as last resort
        warn!(
            "process group {pgid} did not respond to {signal_name} after {}ms, sending SIGKILL",
            stop_timeout.as_millis()
        );
        let ret = unsafe { libc::killpg(pgid, libc::SIGKILL) };
        if ret == -1 {
            let err = std::io::Error::last_os_error();
            if err.raw_os_error() != Some(libc::ESRCH) {
                warn!("failed to send SIGKILL to process group {pgid}: {err}");
            }
        }

        // Wait for SIGKILL to take effect on the whole group (bounded: SIGKILL
        // cannot be caught, so members disappear as soon as the kernel reaps
        // them — anything left after this is stuck in uninterruptible sleep).
        let sigkill_polls = PROCESS_GROUP_SIGKILL_WAIT.as_millis() / 50;
        for _ in 0..sigkill_polls {
            std::thread::sleep(std::time::Duration::from_millis(50));
            if process_group_terminated(pgid) {
                return Ok(true);
            }
        }
        // Report failure so callers do not mark the daemon Stopped (and start
        // a replacement) while a member is still alive.
        Err(miette::miette!(
            "process group {pgid} still has members after SIGKILL \
             (possibly stuck in uninterruptible sleep)"
        ))
    }

    /// Whether any signalable member of the daemon's process group is still
    /// alive. The daemon PID == PGID because daemons are spawned with setsid().
    pub fn process_group_alive(&self, pid: u32) -> bool {
        #[cfg(unix)]
        {
            !process_group_terminated(pid as i32)
        }
        #[cfg(not(unix))]
        {
            self.is_running(pid)
        }
    }

    /// Whether `pid` names a process that has not exited: unlike
    /// [`Self::is_running`], an exited process its parent has not reaped yet
    /// (a zombie) does not count.
    pub fn is_live(&self, pid: u32) -> bool {
        if !self.is_running(pid) {
            return false;
        }
        #[cfg(target_os = "macos")]
        {
            !has_exited(pid)
        }
        #[cfg(not(target_os = "macos"))]
        {
            self.refresh_pids(&[pid]);
            self.lock_system()
                .process(sysinfo::Pid::from_u32(pid))
                .is_none_or(|p| !is_exited_status(p.status()))
        }
    }

    /// Whether the process group `pgid` still has a member that has not
    /// exited. Unlike [`Self::process_group_alive`], a group left holding
    /// only zombies, which nothing reaps when the parent is gone and init
    /// does not, does not count.
    pub fn process_group_has_live_member(&self, pgid: u32) -> bool {
        #[cfg(unix)]
        {
            // Only ESRCH proves the group gone: EPERM means it exists but
            // belongs to another user, so look at its members either way.
            if unsafe { libc::killpg(pgid as i32, 0) } != 0
                && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
            {
                return false;
            }
            self.refresh_processes();
            self.lock_system()
                .processes()
                .iter()
                .any(|(pid, _process)| {
                    let pid = pid.as_u32();
                    if unsafe { libc::getpgid(pid as i32) } != pgid as i32 {
                        return false;
                    }
                    #[cfg(target_os = "macos")]
                    let exited = has_exited(pid);
                    #[cfg(not(target_os = "macos"))]
                    let exited = is_exited_status(_process.status());
                    !exited
                })
        }
        #[cfg(not(unix))]
        {
            self.is_live(pgid)
        }
    }

    #[cfg(target_os = "linux")]
    fn kill_process_group_with_pidfds(
        &self,
        pid: u32,
        expected_start_time: u64,
        _stop_signal: i32,
        stop_timeout: Option<std::time::Duration>,
    ) -> Result<bool> {
        let leader = match open_pidfd(pid) {
            Ok(pidfd) => pidfd,
            Err(err) => {
                warn!("cannot securely identify process group {pid}: {err}");
                return Ok(false);
            }
        };
        if !self.start_time_matches(pid, expected_start_time) {
            debug!("process group {pid} leader identity changed before signaling");
            return Ok(false);
        }

        let mut members = vec![(pid, leader)];
        if let Err(err) = stop_pidfds(&members) {
            let _ = signal_pidfds(&members, libc::SIGCONT, "SIGCONT");
            return Err(err);
        }
        if !pidfd_is_running(&members[0].1) {
            debug!("process group {pid} leader exited before it could be frozen");
            return Ok(false);
        }

        // Stop newly discovered members before rescanning. Once a scan adds
        // nothing, every process capable of forking into this group is frozen,
        // so the pinned set is complete and the PGID cannot be recycled.
        loop {
            let known_members = members.len();
            let added = match extend_process_group_pidfds(pid as i32, &mut members) {
                Ok(added) => added,
                Err(err) => {
                    let _ = signal_pidfds(&members, libc::SIGCONT, "SIGCONT");
                    return Err(miette::miette!(
                        "failed to scan pinned process group {pid}: {err}"
                    ));
                }
            };
            if added == 0 {
                break;
            }
            if let Err(err) = stop_pidfds(&members[known_members..]) {
                let _ = signal_pidfds(&members, libc::SIGCONT, "SIGCONT");
                return Err(err);
            }
        }

        warn!(
            "force-terminating {} pinned orphan process(es) in group {pid}",
            members.len()
        );
        if let Err(err) = signal_pidfds(&members, libc::SIGKILL, "SIGKILL") {
            let _ = signal_pidfds(&members, libc::SIGCONT, "SIGCONT");
            return Err(err);
        }

        let exit_timeout = stop_timeout.unwrap_or_else(|| settings().supervisor_stop_timeout());
        let checks = exit_timeout.as_millis().max(1).div_ceil(50) as usize;
        for _ in 0..checks {
            if members.iter().all(|(_, pidfd)| !pidfd_is_running(pidfd)) {
                return Ok(true);
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        if members.iter().all(|(_, pidfd)| !pidfd_is_running(pidfd)) {
            return Ok(true);
        }

        warn!("one or more pinned processes in orphan group {pid} remained alive after SIGKILL");
        let _ = signal_pidfds(&members, libc::SIGCONT, "SIGCONT");
        Ok(false)
    }

    #[cfg(not(unix))]
    fn kill_process_group(
        &self,
        pid: u32,
        stop_signal: i32,
        stop_timeout: Option<std::time::Duration>,
        expected_start_time: Option<u64>,
    ) -> Result<bool> {
        // Keep the Windows process object alive through taskkill so its
        // numeric PID cannot be recycled after identity validation.
        #[cfg(windows)]
        let _identity_handle = if let Some(expected) = expected_start_time {
            let handle = match open_process_handle(pid) {
                Ok(handle) => handle,
                Err(err) => {
                    warn!("cannot securely identify process {pid}: {err}");
                    return Ok(false);
                }
            };
            if process_start_token_from_handle(handle.0) != Some(expected) {
                debug!("process {pid} identity changed before taskkill");
                return Ok(false);
            }
            Some(handle)
        } else {
            None
        };

        #[cfg(not(windows))]
        if let Some(expected) = expected_start_time
            && !self.start_time_matches(pid, expected)
        {
            debug!("process {pid} identity changed before termination");
            return Ok(false);
        }

        self.kill(pid, stop_signal, stop_timeout, expected_start_time)
    }

    /// Kill a process with graceful shutdown strategy:
    /// 1. Send the configured stop signal and wait up to ~3s (10ms intervals for first 100ms, then 50ms intervals)
    /// 2. If still running, send SIGKILL to force termination
    ///
    /// This ensures fast-exiting processes don't wait unnecessarily,
    /// while stubborn processes eventually get forcefully terminated.
    ///
    /// Returns `Err` if the signal could not be sent (e.g. permission denied
    /// when targeting a process owned by another user/root).
    ///
    /// Signals by PID number, so callers must have pinned the process
    /// identity first; on Linux the pidfd path in
    /// `kill_if_start_time_matches` is used instead. When
    /// `expected_start_time` is given, the start token is re-checked
    /// immediately before the first signal and again before the SIGKILL
    /// escalation: if the process exited and its PID was recycled in either
    /// window, the newcomer is left alone.
    #[cfg(not(target_os = "linux"))]
    fn kill(
        &self,
        pid: u32,
        stop_signal: i32,
        stop_timeout: Option<std::time::Duration>,
        expected_start_time: Option<u64>,
    ) -> Result<bool> {
        debug!("killing process {pid}");

        #[cfg(windows)]
        {
            // The caller holds an open process handle while this runs, which
            // keeps the PID from being recycled, so no re-check is needed.
            let _ = expected_start_time;
            // Windows has no signals. SIGINT is the one with a counterpart,
            // Ctrl+C, so a daemon asking for it gets that first and until its
            // stop timeout to exit; every other signal, and a daemon that is
            // still running after the timeout, is terminated outright with
            // its process tree. The timeout bounds only the graceful part.
            //
            // The tree is the daemon's job object (see `win_job`), opened now
            // while the daemon is alive and its job can be found by name.
            let job = open_process_handle(pid)
                .ok()
                .and_then(|process| crate::win_job::DaemonJob::open(pid, process.0));
            if stop_signal == crate::config_types::StopSignal::SIGINT {
                let stop_timeout =
                    stop_timeout.unwrap_or_else(|| settings().supervisor_stop_timeout());
                if interrupt_and_wait(pid, stop_timeout) {
                    debug!("process {pid} exited after Ctrl+C");
                    // Whatever it started and left running goes with it.
                    if job.as_ref().is_some_and(job_outlives_termination) {
                        return Err(miette::miette!(
                            "process {pid} exited after Ctrl+C, but processes it started may \
                             still be running: its job was not terminated and emptied within {}s",
                            JOB_EXIT_WAIT.as_secs()
                        ));
                    }
                    return Ok(true);
                }
            }
            // Walk the tree first, while the daemon is still there to walk it
            // from: the processes an MSYS or Cygwin shell starts are not in
            // the daemon's job, so terminating the job alone leaves them (and
            // the ports they hold) behind.
            // sysinfo's process.kill() only kills the main process, leaving
            // child processes (e.g. python3 spawned by sh -c) orphaned and
            // still holding ports. The /T flag kills all descendant processes.
            debug!("forcing process tree termination for pid {pid}");
            let output = std::process::Command::new("taskkill")
                .args(["/F", "/T", "/PID"])
                .arg(pid.to_string())
                .hide_console_window()
                .output();
            let taskkill_succeeded = match output {
                Ok(o) if o.status.success() => {
                    debug!("taskkill /F /T /PID {pid} succeeded");
                    true
                }
                Ok(o) => {
                    debug!(
                        "taskkill /F /T /PID {pid} exited with status {}: {}",
                        o.status,
                        String::from_utf8_lossy(&o.stderr).trim()
                    );
                    false
                }
                Err(e) => {
                    debug!("failed to spawn taskkill for pid {pid}: {e}");
                    false
                }
            };
            // Then the job, for what the walk cannot reach: a process whose
            // parent has already exited is still in it.
            let job_outlived = job.as_ref().is_some_and(job_outlives_termination);
            // Brief sleep to let the OS signal the process handle, giving
            // tokio's child.wait() in the monitor task a chance to detect
            // the exit and fire on_stop/on_exit hooks.
            std::thread::sleep(std::time::Duration::from_millis(200));
            if !taskkill_succeeded && self.is_running(pid) {
                return Err(miette::miette!(
                    "taskkill failed and process {pid} is still running"
                ));
            }
            // A process still exiting can hold a port the next start needs,
            // so the stop is not reported as done while one remains.
            if job_outlived {
                return Err(miette::miette!(
                    "processes of daemon {pid} may still be running: its job was not \
                     terminated and emptied within {}s",
                    JOB_EXIT_WAIT.as_secs()
                ));
            }
            Ok(true)
        }

        #[cfg(unix)]
        {
            let sysinfo_pid = sysinfo::Pid::from_u32(pid);
            let signal_name = signal_name(stop_signal);
            // Without pidfds there is no way to bind a signal to a process
            // generation, so re-verify the start token immediately before
            // the first signal. This shrinks the check-to-signal window to
            // the two adjacent syscalls, the tightest this platform allows.
            if let Some(expected) = expected_start_time
                && !self.verify_start_time_before_signal(pid, expected)?
            {
                return Ok(false);
            }
            // Send stop signal for graceful shutdown using libc::kill directly
            // so we can distinguish EPERM (permission denied) from ESRCH
            // (process already gone — possible in a narrow race window).
            debug!("sending {signal_name} to process {pid}");
            let ret = unsafe { libc::kill(pid as i32, stop_signal) };
            if ret == -1 {
                let err = std::io::Error::last_os_error();
                if err.raw_os_error() == Some(libc::ESRCH) {
                    debug!("process {pid} no longer exists");
                    return Ok(false);
                }
                if err.raw_os_error() == Some(libc::EPERM) {
                    return Err(miette::miette!(
                        "failed to send {signal_name} to process {pid}: permission denied"
                    ));
                }
                return Err(miette::miette!(
                    "failed to send {signal_name} to process {pid}: {err}"
                ));
            }

            // Fast check: 10ms intervals, then slower 50ms polling for stop_timeout.
            // Per-daemon timeout overrides the global setting.
            let stop_timeout = stop_timeout.unwrap_or_else(|| settings().supervisor_stop_timeout());
            let fast_ms = 10u64;
            let slow_ms = 50u64;
            let total_ms = stop_timeout.as_millis().max(1) as u64;
            let fast_count = ((total_ms / fast_ms) as usize).min(10);
            let fast_total_ms = fast_ms * fast_count as u64;
            let remaining_ms = total_ms.saturating_sub(fast_total_ms);
            let slow_count = (remaining_ms / slow_ms) as usize;

            for i in 0..fast_count {
                std::thread::sleep(std::time::Duration::from_millis(fast_ms));
                self.refresh_pids(&[pid]);
                if self.is_terminated_or_zombie(sysinfo_pid) {
                    debug!(
                        "process {pid} terminated after {signal_name} ({} ms)",
                        (i + 1) * fast_ms as usize
                    );
                    return Ok(true);
                }
            }

            // Slower check: 50ms intervals for the remainder of stop_timeout
            for i in 0..slow_count {
                std::thread::sleep(std::time::Duration::from_millis(slow_ms));
                self.refresh_pids(&[pid]);
                if self.is_terminated_or_zombie(sysinfo_pid) {
                    debug!(
                        "process {pid} terminated after {signal_name} ({} ms)",
                        fast_total_ms + (i + 1) as u64 * slow_ms
                    );
                    return Ok(true);
                }
            }

            // SIGKILL as last resort after stop_timeout. The PID may have been
            // recycled while we waited: the original exited and an unrelated
            // process took its number, which the liveness polls above cannot
            // tell apart. Re-check the generation before escalating.
            if let Some(expected) = expected_start_time
                && !self.start_time_matches(pid, expected)
            {
                debug!(
                    "process {pid} exited during the stop timeout and its PID was recycled; not sending SIGKILL"
                );
                return Ok(true);
            }
            warn!(
                "process {pid} did not respond to {signal_name} after {}ms, sending SIGKILL",
                stop_timeout.as_millis()
            );
            let ret = unsafe { libc::kill(pid as i32, libc::SIGKILL) };
            if ret == -1 {
                let err = std::io::Error::last_os_error();
                if err.raw_os_error() != Some(libc::ESRCH) {
                    warn!("failed to send SIGKILL to process {pid}: {err}");
                }
            }

            // Brief wait for SIGKILL to take effect
            std::thread::sleep(std::time::Duration::from_millis(100));
            Ok(true)
        }
    }

    /// Check if a process is terminated or is a zombie.
    /// On Linux, zombie processes still have /proc/[pid] entries but are effectively dead.
    /// This prevents unnecessary signal escalation for processes that have already exited.
    #[cfg(all(unix, not(target_os = "linux")))]
    fn is_terminated_or_zombie(&self, sysinfo_pid: sysinfo::Pid) -> bool {
        let system = self.lock_system();
        match system.process(sysinfo_pid) {
            None => true,
            Some(process) => {
                matches!(process.status(), sysinfo::ProcessStatus::Zombie)
            }
        }
    }

    pub(crate) fn refresh_processes(&self) {
        let mut system = self.lock_system();
        system.refresh_processes(ProcessesToUpdate::All, true);
        // On Windows, refresh_processes() does not update CPU usage.
        // sysinfo requires a separate refresh_cpu_usage() call to compute
        // the CPU delta between two samples. The first call stores the
        // baseline; subsequent calls return the actual percentage.
        #[cfg(windows)]
        system.refresh_cpu_usage();
    }

    /// Refresh only specific PIDs instead of all processes.
    /// More efficient when you only need to check a small set of known PIDs.
    pub(crate) fn refresh_pids(&self, pids: &[u32]) {
        let sysinfo_pids: Vec<sysinfo::Pid> =
            pids.iter().map(|p| sysinfo::Pid::from_u32(*p)).collect();
        self.lock_system()
            .refresh_processes(ProcessesToUpdate::Some(&sysinfo_pids), true);
    }

    /// Full process-table refresh, throttled to at most once per
    /// [`FULL_REFRESH_INTERVAL`] **among the callers that use this gated
    /// path** (web API polling, TUI frames, process-tree endpoints). Callers
    /// that bypass the gate — e.g. `refresh_processes()` directly in the
    /// active-port probe — do not update `last_full_refresh`, so a gated
    /// caller right after may still pay a scan. The first call always
    /// refreshes.
    ///
    /// Callers that need to observe *new* descendants (e.g. the active-port
    /// probe right after a daemon spawns) must still call `refresh_processes`
    /// directly, since a throttled refresh may miss children forked since the
    /// last scan.
    ///
    /// Lock order: this method holds `last_full_refresh` while
    /// `refresh_processes` takes `system`. Never acquire `system` first and
    /// then call this method, or the reverse order would deadlock.
    pub(crate) fn refresh_if_stale(&self) {
        let mut last = self
            .last_full_refresh
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if last.is_none_or(|t| t.elapsed() >= FULL_REFRESH_INTERVAL) {
            self.refresh_processes();
            *last = Some(Instant::now());
        }
    }

    /// Get aggregated stats for multiple process trees in a single pass.
    ///
    /// Builds the parent→children map once (O(N)) and then BFS-es from each
    /// root PID (O(D_i) per daemon). Total cost is O(N + ΣD_i) instead of
    /// O(D × N) when collecting stats for each daemon separately.
    pub fn get_batch_group_stats(&self, pids: &[u32]) -> Vec<(u32, Option<ProcessStats>)> {
        if pids.is_empty() {
            return Vec::new();
        }

        let system = self.lock_system();
        let processes = system.processes();

        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);

        // Build parent → children map once for all daemons
        let mut children_map: ParentToChildren = HashMap::new();
        for (child_pid, child) in processes {
            // Skip Linux userland threads: they report the same memory as their parent process,
            // so including them would cause massive double-counting.
            if child.thread_kind().is_some() {
                continue;
            }
            if let Some(ppid) = child.parent() {
                children_map
                    .entry(ppid.as_u32())
                    .or_default()
                    .push(child_pid.as_u32());
            }
        }

        pids.iter()
            .map(|&pid| {
                let root_pid = sysinfo::Pid::from_u32(pid);
                let Some(root) = processes.get(&root_pid) else {
                    return (pid, None);
                };

                let root_disk = root.disk_usage();
                let mut stats = ProcessStats {
                    cpu_percent: root.cpu_usage(),
                    memory_bytes: root.memory(),
                    uptime_secs: now.saturating_sub(root.start_time()),
                    disk_read_bytes: root_disk.read_bytes,
                    disk_write_bytes: root_disk.written_bytes,
                };

                for child_pid in descendant_pids(pid, &children_map) {
                    if let Some(child) = processes.get(&sysinfo::Pid::from_u32(child_pid)) {
                        let disk = child.disk_usage();
                        stats.cpu_percent += child.cpu_usage();
                        stats.memory_bytes += child.memory();
                        stats.disk_read_bytes += disk.read_bytes;
                        stats.disk_write_bytes += disk.written_bytes;
                    }
                }

                (pid, Some(stats))
            })
            .collect()
    }
    /// Refresh the process tree, then call [`Self::get_batch_group_stats`].
    ///
    /// Always performs a fresh full refresh. This is the correct entry point
    /// for callers that need a new sample rather than a cached one — notably
    /// the resource-limit checks, where counting the same cached CPU sample
    /// twice as two violations would silently weaken enforcement.
    ///
    /// Returns a PID → [`ProcessStats`] map so callers do not have to repeat
    /// the same `filter_map`/`collect` boilerplate.
    pub fn refresh_and_get_batch_stats(&self, pids: &[u32]) -> HashMap<u32, ProcessStats> {
        self.refresh_processes();
        self.get_batch_group_stats(pids)
            .into_iter()
            .filter_map(|(pid, stats)| stats.map(|s| (pid, s)))
            .collect()
    }

    /// Like [`Self::refresh_and_get_batch_stats`], but the full refresh is
    /// throttled to at most once per [`FULL_REFRESH_INTERVAL`]. Concurrent or
    /// frequent callers (web API polling, TUI frames) share a single scan and
    /// read the cached process table in between. Do not use this for resource
    /// enforcement: a cached CPU sample must not be counted as a new
    /// violation.
    pub fn refresh_and_get_batch_stats_if_stale(&self, pids: &[u32]) -> HashMap<u32, ProcessStats> {
        self.refresh_if_stale();
        self.get_batch_group_stats(pids)
            .into_iter()
            .filter_map(|(pid, stats)| stats.map(|s| (pid, s)))
            .collect()
    }

    /// Get process-tree stats for multiple root PIDs, omitting roots that no longer exist.
    pub fn get_batch_tree_stats_map(&self, pids: &[u32]) -> HashMap<u32, ProcessStats> {
        self.get_batch_group_stats(pids)
            .into_iter()
            .filter_map(|(pid, stats)| stats.map(|stats| (pid, stats)))
            .collect()
    }

    /// Get process-tree stats (cpu%, memory bytes, uptime secs, disk I/O) for a given root PID.
    pub fn get_stats(&self, pid: u32) -> Option<ProcessStats> {
        self.get_batch_group_stats(&[pid])
            .into_iter()
            .next()
            .and_then(|(_, stats)| stats)
    }

    /// Get extended process information for a given PID
    pub fn get_extended_stats(&self, pid: u32) -> Option<ExtendedProcessStats> {
        let system = self.lock_system();
        let processes = system.processes();
        let root_pid = sysinfo::Pid::from_u32(pid);
        let p = processes.get(&root_pid)?;

        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);

        let root_disk = p.disk_usage();
        let mut aggregate_stats = ProcessStats {
            cpu_percent: p.cpu_usage(),
            memory_bytes: p.memory(),
            uptime_secs: now.saturating_sub(p.start_time()),
            disk_read_bytes: root_disk.read_bytes,
            disk_write_bytes: root_disk.written_bytes,
        };

        let mut children_map: HashMap<sysinfo::Pid, Vec<sysinfo::Pid>> = HashMap::new();
        for (child_pid, child) in processes {
            if let Some(ppid) = child.parent() {
                children_map.entry(ppid).or_default().push(*child_pid);
            }
        }

        let mut queue = std::collections::VecDeque::new();
        if let Some(direct_children) = children_map.get(&root_pid) {
            queue.extend(direct_children);
        }
        while let Some(child_pid) = queue.pop_front() {
            if let Some(child) = processes.get(&child_pid) {
                let disk = child.disk_usage();
                aggregate_stats.cpu_percent += child.cpu_usage();
                aggregate_stats.memory_bytes += child.memory();
                aggregate_stats.disk_read_bytes += disk.read_bytes;
                aggregate_stats.disk_write_bytes += disk.written_bytes;
            }
            if let Some(grandchildren) = children_map.get(&child_pid) {
                queue.extend(grandchildren);
            }
        }

        Some(ExtendedProcessStats {
            name: p.name().to_string_lossy().to_string(),
            status: format!("{:?}", p.status()),
            cpu_percent: aggregate_stats.cpu_percent,
            memory_bytes: aggregate_stats.memory_bytes,
            virtual_memory_bytes: p.virtual_memory(),
            uptime_secs: aggregate_stats.uptime_secs,
            thread_count: p.tasks().map(|t| t.len()).unwrap_or(0),
        })
    }
}

#[cfg(target_os = "linux")]
fn process_start_token(pid: u32) -> Option<u64> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let command_end = stat.rfind(')')?;
    // Fields after the command start at field 3 (state); starttime is field 22.
    stat.get(command_end + 1..)?
        .split_whitespace()
        .nth(19)?
        .parse()
        .ok()
}

#[cfg(target_os = "macos")]
fn process_start_token(pid: u32) -> Option<u64> {
    let mut info = std::mem::MaybeUninit::<libc::proc_bsdinfo>::zeroed();
    let size = std::mem::size_of::<libc::proc_bsdinfo>() as i32;
    let read = unsafe {
        libc::proc_pidinfo(
            pid as i32,
            libc::PROC_PIDTBSDINFO,
            0,
            info.as_mut_ptr().cast(),
            size,
        )
    };
    if read != size {
        return None;
    }
    let info = unsafe { info.assume_init() };
    info.pbi_start_tvsec
        .checked_mul(1_000_000)?
        .checked_add(info.pbi_start_tvusec)
}

#[cfg(windows)]
fn process_start_token(pid: u32) -> Option<u64> {
    let handle = open_process_handle(pid).ok()?;
    process_start_token_from_handle(handle.0)
}

#[cfg(windows)]
pub(crate) fn process_start_token_from_handle(handle: HANDLE) -> Option<u64> {
    let mut creation = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    let mut exit = creation;
    let mut kernel = creation;
    let mut user = creation;
    let ok = unsafe { GetProcessTimes(handle, &mut creation, &mut exit, &mut kernel, &mut user) };
    if ok == 0 {
        return None;
    }

    Some((u64::from(creation.dwHighDateTime) << 32) | u64::from(creation.dwLowDateTime))
}

#[cfg(windows)]
struct ProcessHandle(HANDLE);

#[cfg(windows)]
impl Drop for ProcessHandle {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.0);
        }
    }
}

#[cfg(windows)]
fn open_process_handle(pid: u32) -> std::io::Result<ProcessHandle> {
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if handle.is_null() {
        return Err(std::io::Error::last_os_error());
    }
    Ok(ProcessHandle(handle))
}

/// Terminate `job` and wait for it to empty; true unless it is seen to empty,
/// so its processes may still be running.
#[cfg(windows)]
fn job_outlives_termination(job: &crate::win_job::DaemonJob) -> bool {
    // A failed termination proves nothing either way: the job may already be
    // empty, or still hold processes, so its count decides.
    debug!(
        "terminating daemon job; active_processes={:?}",
        job.active_processes()
    );
    let terminated = job.terminate();
    let emptied = job.wait_until_empty(JOB_EXIT_WAIT);
    debug!("terminated a daemon's job: {terminated}; emptied: {emptied}");
    !emptied
}

/// Send Ctrl+C to the console of `pid` and wait up to `timeout` for it to exit.
///
/// Returns whether it exited. If not, the caller still has to terminate it,
/// including when no Ctrl+C was sent: the daemon shares the supervisor's
/// console, or `pitchfork interrupt` could not send it.
#[cfg(windows)]
fn interrupt_and_wait(pid: u32, timeout: Duration) -> bool {
    use crate::console_ctrl::EXIT_SHARED_CONSOLE;
    use windows_sys::Win32::Foundation::{WAIT_FAILED, WAIT_OBJECT_0};
    use windows_sys::Win32::System::Threading::{PROCESS_SYNCHRONIZE, WaitForSingleObject};

    let started = Instant::now();
    debug!("stopping process {pid} with Ctrl+C; timeout={timeout:?}");

    // Opened before the interrupt, so the wait below is for this process
    // even if it exits before the wait starts.
    let handle = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, pid) };
    if handle.is_null() {
        debug!(
            "cannot wait for process {pid}: {}",
            std::io::Error::last_os_error()
        );
        return false;
    }
    let handle = ProcessHandle(handle);

    // The stop timeout covers sending Ctrl+C as well as the exit it asks for,
    // so a `pitchfork interrupt` that hangs cannot hold up the forced stop.
    // A timeout too long for an `Instant` (the setting accepts up to
    // u64::MAX seconds) waits as long as Win32 allows short of forever.
    let deadline = Instant::now().checked_add(timeout);
    let millis_left = || {
        let Some(deadline) = deadline else {
            return u32::MAX - 1;
        };
        let left = deadline.saturating_duration_since(Instant::now());
        u32::try_from(left.as_millis()).unwrap_or(u32::MAX - 1)
    };

    let mut helper = match std::process::Command::new(&*crate::env::PITCHFORK_BIN)
        .args(["interrupt", "--pid"])
        .arg(pid.to_string())
        .arg("--supervisor-pid")
        .arg(std::process::id().to_string())
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .hide_console_window()
        .spawn()
    {
        Ok(helper) => helper,
        Err(e) => {
            debug!("failed to spawn pitchfork interrupt for pid {pid}: {e}");
            return false;
        }
    };
    debug!(
        "spawned interrupt helper {} for pid {pid} after {:?}",
        helper.id(),
        started.elapsed()
    );
    let helper_handle = std::os::windows::io::AsRawHandle::as_raw_handle(&helper);
    let wait = unsafe { WaitForSingleObject(helper_handle as HANDLE, millis_left()) };
    if wait != WAIT_OBJECT_0 {
        if wait == WAIT_FAILED {
            debug!(
                "interrupt helper wait for pid {pid} failed: {}",
                std::io::Error::last_os_error()
            );
        }
        debug!(
            "pitchfork interrupt for pid {pid} did not finish after {:?}; wait={wait:#x}",
            started.elapsed()
        );
        let _ = helper.kill();
        let _ = helper.wait();
        return false;
    }
    match helper.wait_with_output() {
        Ok(o) if o.status.success() => {
            debug!(
                "sent Ctrl+C to process {pid}; interrupt helper finished after {:?}",
                started.elapsed()
            );
        }
        Ok(o) if o.status.code() == Some(EXIT_SHARED_CONSOLE) => {
            debug!("process {pid} shares the supervisor's console; not sending Ctrl+C");
            return false;
        }
        Ok(o) => {
            debug!(
                "pitchfork interrupt for pid {pid} exited with status {}: {}",
                o.status,
                String::from_utf8_lossy(&o.stderr).trim()
            );
            return false;
        }
        Err(e) => {
            debug!("failed to wait for pitchfork interrupt for pid {pid}: {e}");
            return false;
        }
    }

    let wait = unsafe { WaitForSingleObject(handle.0, millis_left()) };
    if wait == WAIT_FAILED {
        debug!(
            "process wait for pid {pid} failed: {}",
            std::io::Error::last_os_error()
        );
    }
    debug!(
        "process {pid} wait after Ctrl+C ended after {:?}; wait={wait:#x}",
        started.elapsed()
    );
    wait == WAIT_OBJECT_0
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn process_start_token(pid: u32) -> Option<u64> {
    let mut system = sysinfo::System::new();
    let sysinfo_pid = sysinfo::Pid::from_u32(pid);
    system.refresh_processes(ProcessesToUpdate::Some(&[sysinfo_pid]), true);
    system
        .process(sysinfo_pid)
        .map(|process| process.start_time())
}

#[cfg(target_os = "linux")]
fn open_pidfd(pid: u32) -> std::io::Result<OwnedFd> {
    let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) };
    if fd < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(unsafe { OwnedFd::from_raw_fd(fd as i32) })
}

#[cfg(target_os = "linux")]
fn pidfd_is_running(pidfd: &OwnedFd) -> bool {
    match try_pidfd_is_running(pidfd) {
        Ok(running) => running,
        Err(err) => {
            warn!("failed to poll pidfd {}: {err}", pidfd.as_raw_fd());
            true
        }
    }
}

#[cfg(target_os = "linux")]
fn try_pidfd_is_running(pidfd: &OwnedFd) -> std::io::Result<bool> {
    let mut pollfd = libc::pollfd {
        fd: pidfd.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    let result = unsafe { libc::poll(&mut pollfd, 1, 0) };
    if result < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(result == 0)
}

#[cfg(target_os = "linux")]
fn signal_pidfds(members: &[(u32, OwnedFd)], signal: i32, signal_name: &str) -> Result<()> {
    for (pid, pidfd) in members {
        if !pidfd_is_running(pidfd) {
            continue;
        }
        let result = unsafe {
            libc::syscall(
                libc::SYS_pidfd_send_signal,
                pidfd.as_raw_fd(),
                signal,
                std::ptr::null::<libc::siginfo_t>(),
                0,
            )
        };
        if result == -1 {
            let err = std::io::Error::last_os_error();
            if err.raw_os_error() == Some(libc::ESRCH) {
                continue;
            }
            return Err(miette::miette!(
                "failed to send {signal_name} to pinned process {pid}: {err}"
            ));
        }
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn stop_pidfds(members: &[(u32, OwnedFd)]) -> Result<()> {
    signal_pidfds(members, libc::SIGSTOP, "SIGSTOP")?;
    for _ in 0..200 {
        if members.iter().all(|(pid, pidfd)| {
            !pidfd_is_running(pidfd) || matches!(linux_process_state(*pid), Some('T' | 't'))
        }) {
            return Ok(());
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    Err(miette::miette!(
        "timed out while freezing orphan process group"
    ))
}

#[cfg(target_os = "linux")]
fn extend_process_group_pidfds(
    pgid: i32,
    members: &mut Vec<(u32, OwnedFd)>,
) -> std::io::Result<usize> {
    let entries = std::fs::read_dir("/proc")?;
    let mut added = 0;
    for entry in entries {
        let entry = entry?;
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|name| name.parse::<u32>().ok())
        else {
            continue;
        };
        let Some(observed_identity) = linux_process_identity(pid) else {
            continue;
        };
        if observed_identity.0 != pgid {
            continue;
        }
        let mut already_pinned = false;
        for (known_pid, pidfd) in members.iter() {
            if *known_pid == pid && try_pidfd_is_running(pidfd)? {
                already_pinned = true;
                break;
            }
        }
        if already_pinned {
            continue;
        }

        let pidfd = match open_pidfd(pid) {
            Ok(pidfd) => pidfd,
            Err(err) if err.raw_os_error() == Some(libc::ESRCH) => continue,
            Err(err) => return Err(err),
        };
        if linux_process_identity(pid) != Some(observed_identity) {
            return Err(std::io::Error::other(format!(
                "process {pid} identity changed while pinning group {pgid}"
            )));
        }
        members.push((pid, pidfd));
        added += 1;
    }
    Ok(added)
}

#[cfg(target_os = "linux")]
fn linux_process_identity(pid: u32) -> Option<(i32, u64)> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let command_end = stat.rfind(')')?;
    let fields: Vec<_> = stat.get(command_end + 1..)?.split_whitespace().collect();
    // Fields after the command start at field 3. pgrp is field 5 and the
    // scheduler-tick start token is field 22.
    Some((fields.get(2)?.parse().ok()?, fields.get(19)?.parse().ok()?))
}

#[cfg(target_os = "linux")]
fn linux_process_state(pid: u32) -> Option<char> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let command_end = stat.rfind(')')?;
    stat.get(command_end + 1..)?
        .split_whitespace()
        .next()?
        .chars()
        .next()
}

/// Walk only the requested descendants, visiting each PID once.
///
/// A process snapshot is not necessarily a tree: Windows retains the parent
/// PID after it exits, and PID reuse can introduce cycles. An ancestry walk
/// through an unrelated cycle used to spin while holding the system mutex.
/// See https://learn.microsoft.com/en-us/windows/win32/cimwin32prov/win32-process#parentprocessid.
fn descendant_pids(root: u32, children_map: &ParentToChildren) -> Vec<u32> {
    let mut seen = std::collections::HashSet::from([root]);
    let mut queue = std::collections::VecDeque::from([root]);
    let mut descendants = Vec::new();

    while let Some(parent) = queue.pop_front() {
        if let Some(children) = children_map.get(&parent) {
            for &child in children {
                if seen.insert(child) {
                    descendants.push(child);
                    queue.push_back(child);
                }
            }
        }
    }

    descendants
}

#[derive(Debug, Clone, Copy)]
pub struct ProcessStats {
    pub cpu_percent: f32,
    pub memory_bytes: u64,
    pub uptime_secs: u64,
    pub disk_read_bytes: u64,
    pub disk_write_bytes: u64,
}

impl ProcessStats {
    pub fn memory_display(&self) -> String {
        format_bytes(self.memory_bytes)
    }

    pub fn cpu_display(&self) -> String {
        format!("{:.1}%", self.cpu_percent)
    }

    pub fn uptime_display(&self) -> String {
        format_duration(self.uptime_secs)
    }

    pub fn disk_read_display(&self) -> String {
        format_bytes_per_sec(self.disk_read_bytes)
    }

    pub fn disk_write_display(&self) -> String {
        format_bytes_per_sec(self.disk_write_bytes)
    }
}

#[derive(Debug, Clone)]
pub struct ExtendedProcessStats {
    pub name: String,
    pub status: String,
    pub cpu_percent: f32,
    pub memory_bytes: u64,
    pub virtual_memory_bytes: u64,
    pub uptime_secs: u64,
    pub thread_count: usize,
}

fn format_bytes(bytes: u64) -> String {
    humanbyte::to_string(bytes, humanbyte::Format::IEC)
}

pub(crate) fn format_duration(secs: u64) -> String {
    if secs < 60 {
        format!("{secs}s")
    } else if secs < 3600 {
        format!("{}m {}s", secs / 60, secs % 60)
    } else if secs < 86400 {
        let hours = secs / 3600;
        let mins = (secs % 3600) / 60;
        format!("{hours}h {mins}m")
    } else {
        let days = secs / 86400;
        let hours = (secs % 86400) / 3600;
        format!("{days}d {hours}h")
    }
}

fn format_bytes_per_sec(bytes: u64) -> String {
    format!("{}/s", humanbyte::to_string(bytes, humanbyte::Format::IEC))
}

/// Check whether a process group has no remaining members that we could
/// still be waiting on.
///
/// `killpg(pgid, 0)` probes for members without delivering a signal:
/// - success: at least one member remains that we may signal — keep waiting.
/// - ESRCH: the group is empty.
/// - EPERM: members remain, but none that we may signal (e.g. a root-owned
///   helper spawned inside the group). Our stop signal and SIGKILL never
///   reached them, so waiting longer cannot make progress — treat the group
///   as terminated, matching the previous leader-only behavior.
///
/// Unreaped zombies still count as members, but they are reaped promptly
/// (the leader by the supervisor's monitoring task via `child.wait()`,
/// orphans by init or the supervisor's PID-1 reaper), so the group empties
/// as soon as every member has actually exited.
#[cfg(unix)]
fn process_group_terminated(pgid: i32) -> bool {
    unsafe { libc::killpg(pgid, 0) != 0 }
}

#[cfg(unix)]
fn signal_name(sig: i32) -> &'static str {
    match sig {
        libc::SIGHUP => "SIGHUP",
        libc::SIGINT => "SIGINT",
        libc::SIGQUIT => "SIGQUIT",
        libc::SIGTERM => "SIGTERM",
        libc::SIGUSR1 => "SIGUSR1",
        libc::SIGUSR2 => "SIGUSR2",
        libc::SIGKILL => "SIGKILL",
        _ => "UNKNOWN",
    }
}

/// Whether `pid` has exited, including one that only waits to be reaped.
///
/// Asks the kernel rather than sysinfo, whose status is wrong both ways here:
/// it reports a process whose thread is in an uninterruptible wait, as one that
/// is loading its program often is, as `Dead`, and does not list a zombie.
#[cfg(target_os = "macos")]
fn has_exited(pid: u32) -> bool {
    // A nonzero argument makes the lookup include zombies.
    const INCLUDE_ZOMBIES: u64 = 1;
    let mut info = std::mem::MaybeUninit::<libc::proc_bsdinfo>::zeroed();
    let size = std::mem::size_of::<libc::proc_bsdinfo>() as i32;
    let read = unsafe {
        libc::proc_pidinfo(
            pid as i32,
            libc::PROC_PIDTBSDINFO,
            INCLUDE_ZOMBIES,
            info.as_mut_ptr().cast(),
            size,
        )
    };
    if read != size {
        // Only ESRCH proves it gone; another user's process may be unreadable.
        return std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH);
    }
    unsafe { info.assume_init() }.pbi_status == libc::SZOMB
}

/// Whether a process in this state has exited and only waits to be reaped.
#[cfg(not(target_os = "macos"))]
fn is_exited_status(status: sysinfo::ProcessStatus) -> bool {
    matches!(
        status,
        sysinfo::ProcessStatus::Zombie | sysinfo::ProcessStatus::Dead
    )
}

#[cfg(test)]
mod format_tests {
    use super::*;

    /// The kernel can catch a live process in an uninterruptible wait at any
    /// moment, most often while it execs. Taking that for an exit leaves the
    /// `start` waiting on that process without an answer.
    #[cfg(unix)]
    #[test]
    fn a_process_that_is_starting_up_is_live() {
        let procs = Procs::new();
        for _ in 0..100 {
            let mut child = std::process::Command::new("sh")
                .args(["-c", "exec sleep 60"])
                .spawn()
                .unwrap();
            let pid = child.id();
            let deadline = Instant::now() + Duration::from_millis(20);
            let mut live = true;
            while live && Instant::now() < deadline {
                live = procs.is_live(pid);
            }
            let status = procs
                .lock_system()
                .process(sysinfo::Pid::from_u32(pid))
                .map(|p| p.status());
            child.kill().unwrap();
            child.wait().unwrap();
            assert!(live, "running process reported as exited: {status:?}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn an_exited_process_not_yet_reaped_is_not_live() {
        let procs = Procs::new();
        let mut child = std::process::Command::new("sleep")
            .arg("60")
            .spawn()
            .unwrap();
        let pid = child.id();
        // Asserted only once the child is reaped, so a failure leaves nothing
        // running.
        let live_before_kill = procs.is_live(pid);
        child.kill().unwrap();
        // Not reaped until `wait` below, so it stays a zombie.
        let deadline = Instant::now() + Duration::from_secs(5);
        while procs.is_live(pid) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        let live = procs.is_live(pid);
        let running = procs.is_running(pid);
        child.wait().unwrap();
        assert!(live_before_kill, "running process reported as exited");
        assert!(running, "the zombie must still hold its PID");
        assert!(!live, "zombie reported as live");
    }

    #[test]
    fn process_start_time_check_rejects_mismatch() {
        let procs = Procs::new();
        let pid = std::process::id();
        procs.refresh_pids(&[pid]);
        let actual = procs
            .start_time(pid)
            .expect("current process should have a start time");

        assert_ne!(procs.start_time(pid), Some(actual.saturating_add(1)));
    }

    #[test]
    fn test_format_bytes() {
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(1024), "1.0 KiB");
        assert_eq!(format_bytes(1536), "1.5 KiB");
        assert_eq!(format_bytes(50 * 1024 * 1024), "50.0 MiB");
        assert_eq!(format_bytes(3 * 1024 * 1024 * 1024), "3.0 GiB");
        // rolls over past GiB instead of showing e.g. "1100.0GB"
        assert_eq!(format_bytes(1100 * 1024 * 1024 * 1024), "1.1 TiB");
    }

    #[test]
    fn test_format_bytes_per_sec() {
        assert_eq!(format_bytes_per_sec(512), "512 B/s");
        assert_eq!(format_bytes_per_sec(1536), "1.5 KiB/s");
        assert_eq!(format_bytes_per_sec(2 * 1024 * 1024), "2.0 MiB/s");
    }
}

#[cfg(test)]
mod process_tree_tests {
    use super::{ParentToChildren, descendant_pids};
    use std::time::Duration;

    // Keep a future traversal regression from hanging the test process itself.
    fn assert_descendant_walk(root: u32, edges: &[(u32, &[u32])], expected: &[u32]) {
        let children: ParentToChildren = edges
            .iter()
            .map(|&(pid, children)| (pid, children.to_vec()))
            .collect();
        let (send, recv) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = send.send(descendant_pids(root, &children));
        });
        let mut actual = recv
            .recv_timeout(Duration::from_secs(10))
            .expect("process snapshot traversal must terminate even when parent PIDs cycle");
        actual.sort_unstable();
        assert_eq!(actual, expected);
    }

    #[test]
    fn descendants_ignore_unrelated_parent_cycles() {
        assert_descendant_walk(
            1,
            &[(1, &[2, 3]), (2, &[4]), (9, &[10]), (10, &[9])],
            &[2, 3, 4],
        );
    }

    #[test]
    fn descendants_do_not_include_the_root_when_parent_pids_cycle() {
        assert_descendant_walk(1, &[(1, &[2]), (2, &[3]), (3, &[1])], &[2, 3]);
    }

    #[test]
    fn descendants_visit_each_pid_once_for_self_links_and_duplicate_edges() {
        assert_descendant_walk(1, &[(1, &[1, 2, 2]), (2, &[3]), (3, &[3])], &[2, 3]);
    }

    #[test]
    fn descendants_keep_live_children_of_an_absent_parent() {
        assert_descendant_walk(1, &[(1, &[2]), (2, &[3]), (8, &[9])], &[2, 3]);
        assert_descendant_walk(7, &[(1, &[2])], &[]);
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    use std::os::unix::process::CommandExt;
    use std::process::{Child, Command, Stdio};
    use std::time::{Duration, Instant};

    struct ChildGuard(Child);

    impl Drop for ChildGuard {
        fn drop(&mut self) {
            let pid = self.0.id() as i32;
            // The test process is started in its own session, so PID == PGID.
            let _ = unsafe { libc::killpg(pid, libc::SIGKILL) };
            let _ = self.0.wait();
        }
    }

    #[tokio::test]
    async fn orphan_identity_checked_group_kill_rejects_mismatch() {
        let mut command = Command::new("sleep");
        command
            .arg("30")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        unsafe {
            command.pre_exec(|| {
                if libc::setsid() == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }

        let child = command.spawn().expect("failed to spawn test process");
        let pid = child.id();
        let _child = ChildGuard(child);

        PROCS.refresh_pids(&[pid]);
        let actual_start_time = PROCS
            .start_time(pid)
            .expect("test process should have a start time");

        let killed = PROCS
            .kill_process_group_if_start_time_matches_async(
                pid,
                Some(actual_start_time.saturating_add(1)),
                libc::SIGTERM,
                Some(Duration::from_millis(100)),
            )
            .await
            .expect("identity-checked kill should not error");

        assert!(!killed);
        assert!(PROCS.is_running(pid), "mismatched process must survive");
    }

    /// On Unix platforms without a durable process handle the generation
    /// check runs inside the blocking operation, immediately before the
    /// signal: a matching generation is signalled, a mismatched one is
    /// refused at the last moment.
    #[cfg(all(unix, not(target_os = "linux")))]
    #[tokio::test]
    async fn identity_checked_group_kill_reverifies_inside_blocking_op() {
        let mut command = Command::new("sleep");
        command
            .arg("30")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        unsafe {
            command.pre_exec(|| {
                if libc::setsid() == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }

        let child = command.spawn().expect("failed to spawn test process");
        let pid = child.id();
        let mut child = ChildGuard(child);

        PROCS.refresh_pids(&[pid]);
        let actual_start_time = PROCS
            .start_time(pid)
            .expect("test process should have a start time");

        let killed = PROCS
            .kill_process_group_if_start_time_matches_async(
                pid,
                Some(actual_start_time),
                libc::SIGTERM,
                Some(Duration::from_millis(100)),
            )
            .await
            .expect("identity-checked kill should not error");

        assert!(killed, "matching generation must be signalled");
        // A terminated child remains visible to kill(pid, 0) until its parent
        // reaps it. Poll with a deadline so a missed signal still fails.
        let deadline = Instant::now() + Duration::from_secs(2);
        while child.0.try_wait().unwrap().is_none() {
            assert!(Instant::now() < deadline, "signalled child must exit");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(
            !PROCS.is_running(pid),
            "signalled process group must be gone"
        );
    }

    #[test]
    fn get_stats_includes_descendant_rss() {
        let mut command = Command::new("sh");
        command
            .args(["-c", "sleep 30 & wait"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        unsafe {
            command.pre_exec(|| {
                if libc::setsid() == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }

        let parent = command.spawn().expect("failed to spawn process tree");
        let parent_pid = parent.id();
        let _parent = ChildGuard(parent);

        let procs = Procs::new();
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut child_pids = Vec::new();
        while Instant::now() < deadline {
            procs.refresh_processes();
            child_pids = procs.all_children(parent_pid);
            if !child_pids.is_empty() {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(
            !child_pids.is_empty(),
            "test process tree did not appear under parent pid {parent_pid}"
        );

        procs.refresh_processes();
        child_pids = procs.all_children(parent_pid);
        assert!(
            !child_pids.is_empty(),
            "test process tree disappeared under parent pid {parent_pid}"
        );
        let root_pid = sysinfo::Pid::from_u32(parent_pid);
        let direct_memory = {
            let system = procs.lock_system();
            system
                .process(root_pid)
                .expect("parent process should exist")
                .memory()
        };
        let descendant_memory = {
            let system = procs.lock_system();
            child_pids
                .iter()
                .filter_map(|pid| system.process(sysinfo::Pid::from_u32(*pid)))
                .map(|process| process.memory())
                .sum::<u64>()
        };
        assert!(
            descendant_memory > 0,
            "descendants {child_pids:?} should have nonzero RSS"
        );

        let stats = procs
            .get_stats(parent_pid)
            .expect("parent process should have aggregate stats");

        assert_eq!(
            stats.memory_bytes,
            direct_memory + descendant_memory,
            "get_stats should include descendant RSS for parent pid {parent_pid}; \
             descendants: {child_pids:?}, direct RSS: {direct_memory}, \
             descendant RSS: {descendant_memory}, reported RSS: {}",
            stats.memory_bytes
        );
    }

    #[test]
    fn full_refresh_is_throttled_by_ttl() {
        let procs = Procs::new();

        // First call always refreshes: the table starts empty.
        assert!(
            procs.last_full_refresh.lock().unwrap().is_none(),
            "fresh Procs should have no recorded refresh"
        );
        procs.refresh_if_stale();
        let first = procs.last_full_refresh.lock().unwrap().unwrap();
        assert!(first.elapsed() < FULL_REFRESH_INTERVAL);

        // A second call within the TTL window must NOT refresh again: the
        // recorded timestamp must stay identical (a refresh would advance it).
        procs.refresh_if_stale();
        let second = procs.last_full_refresh.lock().unwrap().unwrap();
        assert_eq!(
            second, first,
            "refresh_if_stale within TTL must skip the refresh and keep the timestamp"
        );

        // Simulate an expired TTL: force the recorded timestamp into the past,
        // then confirm the next call refreshes and advances the timestamp.
        let expired = Instant::now()
            .checked_sub(FULL_REFRESH_INTERVAL + Duration::from_secs(1))
            .expect("system has been up long enough to backdate by 6s");
        *procs.last_full_refresh.lock().unwrap() = Some(expired);
        procs.refresh_if_stale();
        let third = procs.last_full_refresh.lock().unwrap().unwrap();
        assert!(
            third > expired,
            "refresh_if_stale after expired TTL must refresh and advance the timestamp"
        );
        assert!(
            third.elapsed() < FULL_REFRESH_INTERVAL,
            "fresh timestamp after expired-TTL refresh should be recent"
        );
    }
}
