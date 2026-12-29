//! Cooperative resource reservations.
//!
//! `settings.supervisor.resources` sets a machine-wide budget of CPU cores and
//! memory. Daemons that set `resources`, and commands run with
//! `pitchfork exec --cpu/--memory`, reserve part of it before they start and
//! wait while what they ask for does not fit in what is left.
//!
//! The supervisor keeps the ledger: what is granted and who is waiting.
//! Waiters are admitted strictly in the order they asked, so a large
//! reservation is never starved by a stream of small ones. A reservation
//! larger than the whole budget is reduced to the budget, so it runs alone
//! rather than never.
//!
//! A reservation decides only when work may start. Nothing here measures or
//! limits what the work then uses; `cpu_limit` and `memory_limit` do that.

use crate::budget::join::{Joined, MachineLease, Waiting};
use crate::budget::protocol::Amount;
use crate::config_types::Resources;
use crate::daemon_id::DaemonId;
use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant, SystemTime};

/// How much of each resource a reservation asks for.
#[derive(Debug, Clone, Copy, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ResourceRequest {
    /// CPU cores.
    pub cpu: f64,
    /// Memory in bytes.
    pub memory: u64,
}

impl From<Resources> for ResourceRequest {
    fn from(r: Resources) -> Self {
        Self {
            cpu: r.cpu.map(|c| c.0).unwrap_or(0.0),
            memory: r.memory.map(|m| m.0).unwrap_or(0),
        }
    }
}

impl From<ResourceRequest> for Amount {
    fn from(r: ResourceRequest) -> Self {
        Self {
            cpu: r.cpu,
            memory: r.memory,
        }
    }
}

impl From<Amount> for ResourceRequest {
    fn from(a: Amount) -> Self {
        Self {
            cpu: a.cpu,
            memory: a.memory,
        }
    }
}

impl ResourceRequest {
    fn add(self, other: Self) -> Self {
        Self {
            cpu: self.cpu + other.cpu,
            memory: self.memory.saturating_add(other.memory),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.cpu <= 0.0 && self.memory == 0
    }
}

impl std::fmt::Display for ResourceRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut parts = Vec::new();
        if self.cpu > 0.0 {
            parts.push(format!("{} cpu", format_cores(self.cpu)));
        }
        if self.memory > 0 {
            parts.push(format!("{} memory", format_bytes(self.memory)));
        }
        if parts.is_empty() {
            write!(f, "nothing")
        } else {
            write!(f, "{}", parts.join(", "))
        }
    }
}

/// Format a number of cores without a pointless `.0`.
pub fn format_cores(cores: f64) -> String {
    if cores.fract() == 0.0 {
        format!("{cores:.0}")
    } else {
        format!("{cores:.2}")
            .trim_end_matches('0')
            .trim_end_matches('.')
            .to_string()
    }
}

pub fn format_bytes(bytes: u64) -> String {
    crate::config_types::MemoryLimit(bytes).to_string()
}

/// The machine-wide budget. `None` leaves a resource unbudgeted: any amount
/// of it fits.
#[derive(Debug, Clone, Copy, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Budget {
    pub cpu: Option<f64>,
    pub memory: Option<u64>,
}

impl Budget {
    /// The budget configured in `settings.supervisor.resources`.
    pub fn from_settings() -> Self {
        let s = crate::settings::settings();
        let r = &s.supervisor.resources;
        let cpu = (r.cpu.is_finite() && r.cpu > 0.0).then_some(r.cpu);
        let memory = parse_memory(&r.memory);
        Self { cpu, memory }
    }

    /// Whether no resource is budgeted, so every reservation is admitted at
    /// once.
    pub fn is_unlimited(&self) -> bool {
        self.cpu.is_none() && self.memory.is_none()
    }

    /// `request` cut down to fit the whole budget, so a reservation larger
    /// than the machine can still run, alone.
    pub fn clamp(&self, request: ResourceRequest) -> ResourceRequest {
        ResourceRequest {
            cpu: self.cpu.map_or(request.cpu, |b| request.cpu.min(b)),
            memory: self
                .memory
                .map_or(request.memory, |b| request.memory.min(b)),
        }
    }

    /// Whether `request` fits beside what is already `used`.
    fn fits(&self, used: ResourceRequest, request: ResourceRequest) -> bool {
        // A small tolerance so fractional cores that add up exactly fit.
        let cpu_ok = self
            .cpu
            .is_none_or(|b| request.cpu <= 0.0 || used.cpu + request.cpu <= b + 1e-9);
        let memory_ok = self
            .memory
            .is_none_or(|b| request.memory == 0 || used.memory.saturating_add(request.memory) <= b);
        cpu_ok && memory_ok
    }
}

/// Parse a memory budget such as `"48GB"`. Empty or `0` is no budget; an
/// invalid value is warned about and treated as no budget.
fn parse_memory(text: &str) -> Option<u64> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    match text.parse::<crate::config_types::MemoryLimit>() {
        Ok(m) if m.0 > 0 => Some(m.0),
        Ok(_) => None,
        Err(e) => {
            static WARNED: AtomicBool = AtomicBool::new(false);
            if !WARNED.swap(true, Ordering::Relaxed) {
                warn!("ignoring invalid settings.supervisor.resources.memory {text:?}: {e}");
            }
            None
        }
    }
}

/// Who holds or waits for a reservation.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum Holder {
    /// A daemon the supervisor is starting.
    Daemon(DaemonId),
    /// A `pitchfork exec` process, which runs its command itself.
    Exec {
        pid: u32,
        /// The command line, used when no `--name` was given.
        label: String,
        /// Optional display name from `pitchfork exec --name`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
    },
}

impl Holder {
    /// The name shown in `pitchfork resources` and the TUI.
    pub fn display_name(&self) -> String {
        match self {
            Holder::Daemon(id) => id.to_string(),
            Holder::Exec {
                pid,
                name: Some(name),
                ..
            } if !name.is_empty() => format!("{name} (pid {pid})"),
            Holder::Exec { pid, label, .. } => format!("exec {label} (pid {pid})"),
        }
    }
}

impl std::fmt::Display for Holder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.display_name())
    }
}

/// A reservation as shown by `pitchfork resources`.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ReservationInfo {
    pub lease: u64,
    pub holder: Holder,
    /// What was asked for, before any reduction to the budget.
    pub request: ResourceRequest,
    /// When it was asked for, as seconds since the Unix epoch.
    pub since: u64,
    /// When it was granted, as seconds since the Unix epoch.
    /// Absent while the reservation is still waiting.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub granted_at: Option<u64>,
}

impl ReservationInfo {
    /// Timestamp used for the displayed hold or wait duration.
    pub fn duration_since(&self) -> u64 {
        self.granted_at.unwrap_or(self.since)
    }
}

/// The budget, what is in use, and who holds and waits for it.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ResourceSnapshot {
    pub budget: Budget,
    pub used: ResourceRequest,
    pub granted: Vec<ReservationInfo>,
    /// In the order they will be admitted.
    pub queued: Vec<ReservationInfo>,
}

impl ResourceSnapshot {
    /// CPU cores still free, if a CPU budget is set.
    pub fn remaining_cpu(&self) -> Option<f64> {
        self.budget
            .cpu
            .map(|budget| (budget - self.used.cpu).max(0.0))
    }

    /// Memory still free, if a memory budget is set.
    pub fn remaining_memory(&self) -> Option<u64> {
        self.budget
            .memory
            .map(|budget| budget.saturating_sub(self.used.memory))
    }

    /// Why the head of the queue is waiting, for `pitchfork resources` and
    /// the TUI. Later waiters are held by FIFO even when they would fit.
    pub fn queue_reason(&self) -> Option<String> {
        let first = self.queued.first()?;
        let request = self.budget.clamp(first.request);
        let mut why = Vec::new();
        if let Some(available) = self.remaining_cpu()
            && request.cpu > 0.0
            && request.cpu > available + 1e-9
        {
            why.push(format!(
                "needs {} cpu, {} available",
                format_cores(request.cpu),
                format_cores(available)
            ));
        }
        if let Some(available) = self.remaining_memory()
            && request.memory > 0
            && request.memory > available
        {
            why.push(format!(
                "needs {} memory, {} available",
                format_bytes(request.memory),
                format_bytes(available)
            ));
        }
        let head = if why.is_empty() {
            "waiting for its turn".to_string()
        } else {
            why.join("; ")
        };
        Some(if self.queued.len() > 1 {
            format!("Queue: #1 {head}. Later reservations wait in FIFO order.")
        } else {
            format!("Queue: #1 {head}.")
        })
    }
}

/// Seconds since the Unix epoch.
pub fn unix_now() -> u64 {
    unix_secs(SystemTime::now())
}

fn unix_secs(time: SystemTime) -> u64 {
    time.duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Elapsed time since `since`, as `MM:SS` or `HH:MM:SS`.
pub fn elapsed_display(since: u64, now: u64) -> String {
    format_elapsed(now.saturating_sub(since))
}

pub fn format_elapsed(secs: u64) -> String {
    let hours = secs / 3600;
    let minutes = (secs % 3600) / 60;
    let seconds = secs % 60;
    if hours > 0 {
        format!("{hours:02}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes:02}:{seconds:02}")
    }
}

/// Budget and remaining capacity, e.g. `CPU 12/14  Memory 16.0 GB/48.0 GB`.
pub fn capacity_display(snapshot: &ResourceSnapshot) -> String {
    let mut parts = Vec::new();
    if let Some(cpu) = snapshot.budget.cpu {
        parts.push(format!(
            "CPU {}/{}",
            format_cores(snapshot.used.cpu),
            format_cores(cpu)
        ));
    }
    if let Some(memory) = snapshot.budget.memory {
        parts.push(format!(
            "Memory {}/{}",
            format_bytes(snapshot.used.memory),
            format_bytes(memory)
        ));
    }
    if parts.is_empty() {
        "no resource budget".to_string()
    } else {
        parts.join("  ")
    }
}

#[derive(Debug, Clone)]
struct Entry {
    holder: Holder,
    request: ResourceRequest,
    since: SystemTime,
    /// Set when the reservation is admitted. Holding durations use this, not
    /// the enqueue time stored in [`Self::since`].
    granted_at: Option<SystemTime>,
    /// When an `exec` waiter last asked about its place, so one whose client
    /// has gone quiet can be dropped.
    last_seen: Instant,
    /// The `exec` process's start token ([`crate::procs::Procs::start_time`]),
    /// so a PID the OS has since given to another process is not mistaken
    /// for it.
    start_time: Option<u64>,
}

/// Where a reservation stands.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum LeaseState {
    Granted,
    /// Waiting, with this many reservations ahead of it.
    Queued {
        ahead: usize,
    },
    /// Released or cancelled: it no longer exists.
    Gone,
}

/// Granted reservations and the queue of waiters.
#[derive(Debug, Default)]
pub struct Ledger {
    /// Bumped by every change that can affect who is admitted, so waiters
    /// are woken only when there is something new to see.
    version: u64,
    next_lease: u64,
    granted: BTreeMap<u64, Entry>,
    queue: VecDeque<(u64, Entry)>,
}

impl Ledger {
    /// What the granted reservations use, each reduced to `budget`.
    pub fn used(&self, budget: &Budget) -> ResourceRequest {
        self.granted
            .values()
            .fold(ResourceRequest::default(), |acc, e| {
                acc.add(budget.clamp(e.request))
            })
    }

    /// Ask for `request`, joining the back of the queue. Returns the lease
    /// that names the reservation from now on.
    pub fn enqueue(&mut self, holder: Holder, request: ResourceRequest) -> u64 {
        self.enqueue_exec(holder, request, None)
    }

    /// [`Self::enqueue`], recording an `exec` process's start token.
    fn enqueue_exec(
        &mut self,
        holder: Holder,
        request: ResourceRequest,
        start_time: Option<u64>,
    ) -> u64 {
        let lease = self.new_lease();
        self.queue
            .push_back((lease, Entry::new(holder, request, start_time)));
        lease
    }

    /// Record a reservation as granted without waiting for it to fit: one a
    /// daemon already held when a previous supervisor ran it.
    pub fn insert_granted(&mut self, holder: Holder, request: ResourceRequest) -> u64 {
        let lease = self.new_lease();
        let mut entry = Entry::new(holder, request, None);
        entry.granted_at = Some(SystemTime::now());
        self.granted.insert(lease, entry);
        lease
    }

    fn new_lease(&mut self) -> u64 {
        self.version += 1;
        self.next_lease += 1;
        self.next_lease
    }

    /// Grant waiters from the front of the queue for as long as they fit.
    /// Strictly in order: one that does not fit holds back those behind it.
    /// Returns whether anything was granted.
    pub fn admit(&mut self, budget: &Budget) -> bool {
        let mut changed = false;
        let mut used = self.used(budget);
        while let Some((_, front)) = self.queue.front() {
            let request = budget.clamp(front.request);
            if !budget.fits(used, request) {
                break;
            }
            let (lease, mut entry) = self.queue.pop_front().expect("front exists");
            used = used.add(request);
            entry.granted_at = Some(SystemTime::now());
            self.granted.insert(lease, entry);
            changed = true;
        }
        if changed {
            self.version += 1;
        }
        changed
    }

    pub fn state(&self, lease: u64) -> LeaseState {
        if self.granted.contains_key(&lease) {
            return LeaseState::Granted;
        }
        match self.queue.iter().position(|(l, _)| *l == lease) {
            Some(ahead) => LeaseState::Queued { ahead },
            None => LeaseState::Gone,
        }
    }

    /// Note that a waiter is still interested.
    pub fn touch(&mut self, lease: u64) {
        if let Some((_, e)) = self.queue.iter_mut().find(|(l, _)| *l == lease) {
            e.last_seen = Instant::now();
        }
    }

    /// Drop a reservation, granted or waiting. Returns whether it existed.
    pub fn release(&mut self, lease: u64) -> bool {
        let before = self.granted.len() + self.queue.len();
        self.granted.remove(&lease);
        self.queue.retain(|(l, _)| *l != lease);
        self.changed_if(before)
    }

    /// Bump the version if the number of reservations is no longer
    /// `before`. Returns whether it changed.
    fn changed_if(&mut self, before: usize) -> bool {
        let changed = before != self.granted.len() + self.queue.len();
        if changed {
            self.version += 1;
        }
        changed
    }

    /// Drop the waiters (not the granted reservations) `holder_matches`
    /// selects. Returns how many were dropped.
    pub fn cancel_waiting(&mut self, holder_matches: impl Fn(&Holder) -> bool) -> usize {
        let before = self.queue.len();
        self.queue.retain(|(_, e)| !holder_matches(&e.holder));
        let dropped = before - self.queue.len();
        if dropped > 0 {
            self.version += 1;
        }
        dropped
    }

    /// Drop every reservation, granted or waiting, of an `exec` process
    /// that `alive` says is gone, and every `exec` waiter that has not asked
    /// about its place within `stale_after`. Returns whether anything was
    /// dropped.
    ///
    /// `alive` is given the PID and the start token recorded for it, and
    /// says whether that same process is still running.
    pub fn reap(
        &mut self,
        alive: impl Fn(u32, Option<u64>) -> bool,
        stale_after: Duration,
    ) -> bool {
        let dead = |e: &Entry| match &e.holder {
            Holder::Exec { pid, .. } => !alive(*pid, e.start_time),
            Holder::Daemon(_) => false,
        };
        let before = self.granted.len() + self.queue.len();
        self.granted.retain(|_, e| !dead(e));
        let now = Instant::now();
        self.queue.retain(|(_, e)| {
            let stale = matches!(e.holder, Holder::Exec { .. })
                && now.duration_since(e.last_seen) >= stale_after;
            !dead(e) && !stale
        });
        self.changed_if(before)
    }

    pub fn snapshot(&self, budget: &Budget) -> ResourceSnapshot {
        let info = |lease: u64, e: &Entry| ReservationInfo {
            lease,
            holder: e.holder.clone(),
            request: e.request,
            since: unix_secs(e.since),
            granted_at: e.granted_at.map(unix_secs),
        };
        ResourceSnapshot {
            budget: *budget,
            used: self.used(budget),
            granted: self.granted.iter().map(|(l, e)| info(*l, e)).collect(),
            queued: self.queue.iter().map(|(l, e)| info(*l, e)).collect(),
        }
    }
}

impl Entry {
    fn new(holder: Holder, request: ResourceRequest, start_time: Option<u64>) -> Self {
        Self {
            holder,
            request,
            since: SystemTime::now(),
            granted_at: None,
            last_seen: Instant::now(),
            start_time,
        }
    }
}

// ---------------------------------------------------------------------------
// The supervisor's ledger
// ---------------------------------------------------------------------------

static LEDGER: LazyLock<Mutex<Ledger>> = LazyLock::new(|| Mutex::new(Ledger::default()));

/// Bumped whenever the ledger changes, so waiters re-check where they stand.
static CHANGED: LazyLock<tokio::sync::watch::Sender<u64>> =
    LazyLock::new(|| tokio::sync::watch::Sender::new(0));

/// How long an `exec` waiter may go without asking about its place before it
/// is dropped from the queue.
const EXEC_STALE_AFTER: Duration = Duration::from_secs(30);

/// Run `f` on the ledger, then admit whoever now fits under the current
/// budget, and wake the waiters if anything changed.
fn with_ledger<R>(f: impl FnOnce(&mut Ledger) -> R) -> R {
    let budget = Budget::from_settings();
    let mut ledger = LEDGER.lock().unwrap_or_else(|e| e.into_inner());
    let before = ledger.version;
    let result = f(&mut ledger);
    ledger.admit(&budget);
    let changed = ledger.version != before;
    drop(ledger);
    if changed {
        wake_all();
    }
    result
}

/// Record daemon `id`'s reservation as granted without waiting: it was
/// granted by a previous supervisor, and the daemon still runs.
fn restore_for_daemon(id: &DaemonId, resources: Resources) -> Lease {
    let request = ResourceRequest::from(resources);
    Lease::new(with_ledger(|l| {
        l.insert_granted(Holder::Daemon(id.clone()), request)
    }))
}

/// Reservations put back at startup for daemons a previous supervisor left
/// running, until each is adopted ([`take_restored`]), replaced by a new
/// start of the daemon ([`forget_restored`]), or its process is gone
/// ([`reap`]). Each with the process it belongs to: PID and start token.
static RESTORED: LazyLock<Mutex<std::collections::HashMap<DaemonId, Restored>>> =
    LazyLock::new(Default::default);

/// A restored reservation: the process's PID and start token, and the lease.
type Restored = (u32, Option<u64>, Lease);

/// Put back the reservations of daemons a previous supervisor left
/// running, as `(id, pid, start token, resources)`. Called at startup
/// before anything can ask for a reservation, so new work is never granted
/// a share such a daemon still uses, whether or not it ends up adopted.
pub fn restore_surviving(
    daemons: impl IntoIterator<Item = (DaemonId, u32, Option<u64>, Resources)>,
) {
    for (id, pid, start_time, resources) in daemons {
        if resources.is_empty() || !process_alive(pid, start_time) {
            continue;
        }
        let lease = restore_for_daemon(&id, resources);
        let old = RESTORED
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id, (pid, start_time, lease));
        drop(old);
    }
}

/// The reservation restored at startup for daemon `id`'s process `pid`,
/// for the supervisor that adopts it to hold until the process exits.
pub fn take_restored(id: &DaemonId, pid: u32) -> Option<Lease> {
    let mut restored = RESTORED.lock().unwrap_or_else(|e| e.into_inner());
    if restored.get(id).is_some_and(|(p, _, _)| *p == pid) {
        restored.remove(id).map(|(_, _, lease)| lease)
    } else {
        None
    }
}

/// Drop the reservation restored for daemon `id` if its process is gone: a
/// new start of the daemon is about to reserve its own. One whose process
/// still runs (not yet adopted or cleaned up) keeps its share, and the new
/// start waits for it like for anyone else's.
pub fn forget_restored(id: &DaemonId) {
    let old = {
        let mut restored = RESTORED.lock().unwrap_or_else(|e| e.into_inner());
        match restored.get(id) {
            Some((pid, start_time, _)) if !process_alive(*pid, *start_time) => restored.remove(id),
            _ => None,
        }
    };
    drop(old);
}

/// The PID of daemon `id`'s previous process, if a reservation was
/// restored for it at startup and it still runs. A new start of the daemon
/// must not run beside it, nor wait for its share: it would hold the
/// daemon's lock, which cleaning up or adopting that process needs.
pub fn restored_still_running(id: &DaemonId) -> Option<u32> {
    let restored = RESTORED.lock().unwrap_or_else(|e| e.into_inner());
    let (pid, start_time, _) = restored.get(id)?;
    process_alive(*pid, *start_time).then_some(*pid)
}

/// Drop the restored reservations whose processes are gone. Run by every
/// waiter as well as periodically, so capacity a dead process held is free
/// at once rather than on the next interval.
fn reap_restored() {
    // Cheap when, as usual, nothing was restored.
    let gone: Vec<_> = {
        let mut restored = RESTORED.lock().unwrap_or_else(|e| e.into_inner());
        if restored.is_empty() {
            return;
        }
        let dead: Vec<DaemonId> = restored
            .iter()
            .filter(|(_, (pid, start_time, _))| !process_alive(*pid, *start_time))
            .map(|(id, _)| id.clone())
            .collect();
        dead.iter().filter_map(|id| restored.remove(id)).collect()
    };
    // Released outside the lock: dropping a lease takes the ledger's.
    drop(gone);
}

/// The budget, what is in use, and who holds and waits for it.
pub fn snapshot() -> ResourceSnapshot {
    let budget = Budget::from_settings();
    LEDGER
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .snapshot(&budget)
}

/// A reservation held in the supervisor's ledger, and the daemon's share of
/// the machine's budget where there is one; both released on drop.
#[derive(Debug)]
pub struct Lease {
    id: u64,
    machine: Option<MachineShare>,
}

impl Lease {
    fn new(id: u64) -> Self {
        Self { id, machine: None }
    }

    /// Pass the share of the machine's budget to the daemon's process, now
    /// that it has one. Should this supervisor die, the share then stays with
    /// the daemon for as long as it runs. Does not block.
    pub fn hand_over(&self, pid: u32) {
        if let Some(MachineShare(share)) = &self.machine {
            share.hand_over(pid);
        }
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        let lease = self.id;
        with_ledger(|l| l.release(lease));
    }
}

/// A daemon's share of the machine's budget; released on drop.
#[derive(Debug)]
struct MachineShare(MachineLease);

impl Drop for MachineShare {
    fn drop(&mut self) {
        // Until it works: before the daemon has a process, this supervisor is
        // the holder, and it lives on.
        self.0.release_in_background();
    }
}

/// Daemons whose start waits for a share of the machine's budget. They hold
/// their reservation here meanwhile, so the queue does not show them.
static WAITING_FOR_MACHINE: LazyLock<Mutex<std::collections::HashSet<DaemonId>>> =
    LazyLock::new(Default::default);

fn waiting_for_machine() -> std::sync::MutexGuard<'static, std::collections::HashSet<DaemonId>> {
    WAITING_FOR_MACHINE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

/// Reserve `request` for daemon `id` from the machine's budget, waiting until
/// it fits. `Ok(None)` if the start goes ahead without, and an error if it
/// was called off.
async fn join_machine(
    id: &DaemonId,
    request: ResourceRequest,
    shutting_down: &AtomicBool,
) -> Result<Option<MachineShare>, CalledOff> {
    if !crate::budget::join::installed() {
        return Ok(None);
    }
    /// Ends the wait below however this function ends.
    struct EndWait<'a>(&'a DaemonId, std::sync::Arc<AtomicBool>);
    impl Drop for EndWait<'_> {
        fn drop(&mut self) {
            self.1.store(true, Ordering::Release);
            waiting_for_machine().remove(self.0);
        }
    }
    let cancelled = std::sync::Arc::new(AtomicBool::new(false));
    waiting_for_machine().insert(id.clone());
    let _end_wait = EndWait(id, cancelled.clone());

    let (label, flag) = (id.to_string(), cancelled.clone());
    let mut wait = tokio::task::spawn_blocking(move || {
        let mut announced = false;
        let joined = crate::budget::join::acquire(
            &label,
            request.into(),
            // The daemon has no process yet.
            std::process::id(),
            || flag.load(Ordering::Acquire),
            |on| {
                let status = match on {
                    Waiting::InLine(status) => status,
                    Waiting::Full(why) => {
                        warn!("daemon {label}: waiting to join the machine's shared budget: {why}");
                        return;
                    }
                };
                if !std::mem::replace(&mut announced, true) {
                    info!(
                        "daemon {label}: waiting for {} of the machine's shared budget ({} ahead)",
                        ResourceRequest::from(status.amount),
                        status.ahead.unwrap_or(0)
                    );
                }
            },
        );
        match joined {
            // Wrapped here, so that it is released if nobody takes it.
            Joined::Granted(lease) => {
                if announced && !flag.load(Ordering::Acquire) {
                    info!(
                        "daemon {label}: reserved {} of the machine's shared budget, starting",
                        ResourceRequest::from(lease.amount())
                    );
                }
                Ok(Some(MachineShare(lease)))
            }
            Joined::Cancelled => Err(CalledOff),
            Joined::Without(e) => {
                warn!("daemon {label}: starting without a share of it: {e}");
                Ok(None)
            }
        }
    });
    let mut look = tokio::time::interval(Duration::from_millis(100));
    loop {
        tokio::select! {
            result = &mut wait => {
                let share = result.unwrap_or_else(|e| {
                    error!("daemon {id}: waiting for the machine's shared budget failed: {e}");
                    Ok(None)
                })?;
                // Granted just as the start was called off.
                if is_cancelling(id) || shutting_down.load(Ordering::Acquire) {
                    return Err(CalledOff);
                }
                return Ok(share);
            }
            _ = look.tick() => {
                if is_cancelling(id) || shutting_down.load(Ordering::Acquire) {
                    // Not waited for: the service may be slow to answer. The
                    // thread withdraws the request, and gives back what it
                    // may be granted before that.
                    return Err(CalledOff);
                }
            }
        }
    }
}

struct CalledOff;

/// Reserve `resources` for daemon `id`, waiting until they fit.
///
/// Returns `None` without a reservation when the wait is called off: the
/// daemon was stopped or disabled ([`cancel_daemon`]), or `shutting_down`
/// was set. The reservation is held until the returned lease is dropped.
pub async fn acquire_for_daemon(
    id: &DaemonId,
    resources: Resources,
    shutting_down: &AtomicBool,
) -> Option<Lease> {
    let request = ResourceRequest::from(resources);
    let mut changed = CHANGED.subscribe();
    let mut lease = Lease::new(with_ledger(|l| {
        l.enqueue(Holder::Daemon(id.clone()), request)
    }));
    let mut announced = false;
    loop {
        // Seen before looking, so a change from here on wakes the wait below.
        changed.borrow_and_update();
        reap_restored();
        if is_cancelling(id) {
            info!("daemon {id}: start called off while waiting for resources");
            return None;
        }
        // Re-admitted each time round: the budget may have been raised by a
        // settings reload, which nothing else wakes the queue for.
        match with_ledger(|l| l.state(lease.id)) {
            LeaseState::Granted => {
                // Granted just now, perhaps by the reaping above, after the
                // shutdown check below last ran: nothing may start now.
                if shutting_down.load(Ordering::Acquire) {
                    return None;
                }
                if announced {
                    info!("daemon {id}: reserved {request}, starting");
                }
                // Always second: with one order everywhere, no two starts can
                // each hold what the other waits for.
                match join_machine(id, request, shutting_down).await {
                    Ok(share) => lease.machine = share,
                    Err(CalledOff) => {
                        info!("daemon {id}: start called off while waiting for resources");
                        return None;
                    }
                }
                return Some(lease);
            }
            LeaseState::Gone => {
                info!("daemon {id}: start called off while waiting for resources");
                // Already out of the ledger; dropping the lease is a no-op.
                return None;
            }
            LeaseState::Queued { ahead } => {
                if !announced {
                    announced = true;
                    let s = snapshot();
                    info!(
                        "daemon {id}: waiting for {request} ({} in use of {}; {ahead} ahead)",
                        s.used,
                        budget_display(&s.budget)
                    );
                }
            }
        }
        if shutting_down.load(Ordering::Acquire) {
            return None;
        }
        tokio::select! {
            _ = changed.changed() => {}
            _ = tokio::time::sleep(Duration::from_secs(1)) => {}
        }
    }
}

/// Daemons with a stop (or disable) on its way: a start of one waiting for
/// resources gives up, whether it joined the queue before the stop asked or
/// after. Counted, since two stops can be on their way at once.
static CANCELLING: LazyLock<Mutex<std::collections::HashMap<DaemonId, usize>>> =
    LazyLock::new(Default::default);

fn is_cancelling(id: &DaemonId) -> bool {
    CANCELLING
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains_key(id)
}

/// Call off any start of daemon `id` that is waiting for resources, for as
/// long as the returned guard is held. A stop holds it until it has the
/// daemon's stop lock, which a waiting start holds and gives up once called
/// off. A granted reservation of a running daemon is left alone: that is
/// released when its process exits.
#[must_use = "starts are called off only while the guard is held"]
pub fn cancel_daemon(id: &DaemonId) -> CancelGuard {
    *CANCELLING
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .entry(id.clone())
        .or_default() += 1;
    let cancelled =
        with_ledger(|l| l.cancel_waiting(|h| matches!(h, Holder::Daemon(d) if d == id)))
            + usize::from(waiting_for_machine().contains(id));
    CancelGuard {
        id: id.clone(),
        cancelled,
    }
}

/// See [`cancel_daemon`].
pub struct CancelGuard {
    id: DaemonId,
    cancelled: usize,
}

impl CancelGuard {
    /// Whether a start that was waiting for resources was called off.
    pub fn cancelled_a_start(&self) -> bool {
        self.cancelled > 0
    }
}

impl Drop for CancelGuard {
    fn drop(&mut self) {
        let mut cancelling = CANCELLING.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(count) = cancelling.get_mut(&self.id) {
            *count -= 1;
            if *count == 0 {
                cancelling.remove(&self.id);
            }
        }
    }
}

/// Wake every waiter, so one waiting for a daemon start notices shutdown.
pub fn wake_all() {
    CHANGED.send_modify(|g| *g = g.wrapping_add(1));
}

/// Answer to an `exec` process asking for, or about, its reservation.
#[derive(Debug, Clone, PartialEq)]
pub enum ExecAnswer {
    /// The amount is not one that can be reserved.
    Invalid,
    Granted {
        lease: u64,
    },
    Queued {
        lease: u64,
        ahead: usize,
    },
    Gone,
}

/// Reserve `request` for `pitchfork exec` process `pid`, or ask how an
/// earlier reservation `lease` is doing. Waits up to `wait` for it to be
/// granted before answering, so a client polling in a loop sees a grant
/// promptly without holding one request open past its IPC timeout.
pub async fn acquire_for_exec(
    lease: Option<u64>,
    pid: u32,
    label: String,
    name: Option<String>,
    request: ResourceRequest,
    wait: Duration,
) -> ExecAnswer {
    // A negative one would free what others reserved.
    if !request.cpu.is_finite() || request.cpu < 0.0 {
        return ExecAnswer::Invalid;
    }
    let mut changed = CHANGED.subscribe();
    let start_time = match lease {
        Some(_) => None,
        None => crate::procs::PROCS.start_time(pid),
    };
    let lease = with_ledger(|l| {
        l.reap(process_alive, EXEC_STALE_AFTER);
        match lease {
            Some(lease) => {
                l.touch(lease);
                lease
            }
            None => l.enqueue_exec(Holder::Exec { pid, label, name }, request, start_time),
        }
    });
    let deadline = tokio::time::Instant::now() + wait;
    loop {
        changed.borrow_and_update();
        reap_restored();
        match with_ledger(|l| l.state(lease)) {
            LeaseState::Granted => return ExecAnswer::Granted { lease },
            LeaseState::Gone => return ExecAnswer::Gone,
            LeaseState::Queued { ahead } => {
                if tokio::time::Instant::now() >= deadline {
                    return ExecAnswer::Queued { lease, ahead };
                }
            }
        }
        tokio::select! {
            _ = changed.changed() => {}
            _ = tokio::time::sleep_until(deadline) => {}
        }
    }
}

/// Release an `exec` process's reservation.
pub fn release(lease: u64) {
    with_ledger(|l| l.release(lease));
}

/// Drop the reservations of `exec` processes that have gone away. Called
/// periodically by the supervisor.
pub fn reap() {
    with_ledger(|l| l.reap(process_alive, EXEC_STALE_AFTER));
    reap_restored();
}

/// Whether `pid` still runs and, if its start token was recorded, is still
/// the same process. A process that has exited but not been reaped (a
/// zombie, which keeps its PID and start token) does not count. A token
/// that cannot be read right now is no evidence either way, so liveness
/// decides.
fn process_alive(pid: u32, start_time: Option<u64>) -> bool {
    let procs = &crate::procs::PROCS;
    if !procs.is_live(pid) {
        return false;
    }
    match (start_time, procs.start_time(pid)) {
        (Some(recorded), Some(current)) => recorded == current,
        _ => true,
    }
}

/// A budget for messages, e.g. `14 cpu, 48GB memory`.
pub fn budget_display(budget: &Budget) -> String {
    let mut parts = Vec::new();
    if let Some(cpu) = budget.cpu {
        parts.push(format!("{} cpu", format_cores(cpu)));
    }
    if let Some(memory) = budget.memory {
        parts.push(format!("{} memory", format_bytes(memory)));
    }
    if parts.is_empty() {
        "an unlimited budget".to_string()
    } else {
        parts.join(", ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GB: u64 = 1_000_000_000;

    fn req(cpu: f64, memory: u64) -> ResourceRequest {
        ResourceRequest { cpu, memory }
    }

    fn exec(pid: u32) -> Holder {
        Holder::Exec {
            pid,
            label: format!("job{pid}"),
            name: None,
        }
    }

    fn budget(cpu: f64, memory: u64) -> Budget {
        Budget {
            cpu: Some(cpu),
            memory: Some(memory),
        }
    }

    #[tokio::test]
    async fn an_amount_that_would_free_others_is_refused() {
        for cpu in [-3.0, f64::NAN, f64::INFINITY] {
            let request = ResourceRequest { cpu, memory: 0 };
            let pid = std::process::id();
            let answer =
                acquire_for_exec(None, pid, "x".into(), None, request, Duration::ZERO).await;
            assert_eq!(answer, ExecAnswer::Invalid, "{cpu}");
        }
    }

    #[test]
    fn reservations_that_fit_are_granted_together() {
        let b = budget(14.0, 48 * GB);
        let mut l = Ledger::default();
        let a = l.enqueue(exec(1), req(4.0, 8 * GB));
        let c = l.enqueue(exec(2), req(10.0, 8 * GB));
        l.admit(&b);
        assert_eq!(l.state(a), LeaseState::Granted);
        assert_eq!(l.state(c), LeaseState::Granted);
        assert_eq!(l.used(&b), req(14.0, 16 * GB));
    }

    #[test]
    fn a_reservation_that_does_not_fit_waits_for_a_release() {
        let b = budget(14.0, 48 * GB);
        let mut l = Ledger::default();
        let a = l.enqueue(exec(1), req(10.0, 0));
        let c = l.enqueue(exec(2), req(10.0, 0));
        l.admit(&b);
        assert_eq!(l.state(a), LeaseState::Granted);
        assert_eq!(l.state(c), LeaseState::Queued { ahead: 0 });
        assert!(l.release(a));
        l.admit(&b);
        assert_eq!(l.state(c), LeaseState::Granted);
    }

    #[test]
    fn memory_is_budgeted_separately_from_cpu() {
        let b = budget(14.0, 16 * GB);
        let mut l = Ledger::default();
        let a = l.enqueue(exec(1), req(1.0, 12 * GB));
        let c = l.enqueue(exec(2), req(1.0, 8 * GB));
        l.admit(&b);
        assert_eq!(l.state(a), LeaseState::Granted);
        assert_eq!(l.state(c), LeaseState::Queued { ahead: 0 });
    }

    #[test]
    fn waiters_are_admitted_strictly_in_order() {
        let b = budget(14.0, 48 * GB);
        let mut l = Ledger::default();
        let running = l.enqueue(exec(1), req(10.0, 0));
        l.admit(&b);
        let big = l.enqueue(exec(2), req(10.0, 0));
        // Fits beside `running`, but must not jump ahead of `big`.
        let small = l.enqueue(exec(3), req(2.0, 0));
        l.admit(&b);
        assert_eq!(l.state(big), LeaseState::Queued { ahead: 0 });
        assert_eq!(l.state(small), LeaseState::Queued { ahead: 1 });
        l.release(running);
        l.admit(&b);
        assert_eq!(l.state(big), LeaseState::Granted);
        assert_eq!(l.state(small), LeaseState::Granted);
    }

    #[test]
    fn a_reservation_larger_than_the_budget_runs_alone() {
        let b = budget(8.0, 48 * GB);
        let mut l = Ledger::default();
        let huge = l.enqueue(exec(1), req(32.0, 0));
        let next = l.enqueue(exec(2), req(1.0, 0));
        l.admit(&b);
        assert_eq!(l.state(huge), LeaseState::Granted);
        assert_eq!(l.state(next), LeaseState::Queued { ahead: 0 });
        assert_eq!(l.used(&b), req(8.0, 0));
    }

    #[test]
    fn an_unbudgeted_resource_never_holds_anything_back() {
        let b = Budget {
            cpu: Some(4.0),
            memory: None,
        };
        let mut l = Ledger::default();
        let a = l.enqueue(exec(1), req(1.0, 1000 * GB));
        let c = l.enqueue(exec(2), req(1.0, 1000 * GB));
        l.admit(&b);
        assert_eq!(l.state(a), LeaseState::Granted);
        assert_eq!(l.state(c), LeaseState::Granted);
        assert!(Budget::default().is_unlimited());
    }

    #[test]
    fn a_reservation_of_nothing_is_granted_even_when_the_budget_is_full() {
        let b = budget(4.0, 0);
        let mut l = Ledger::default();
        l.enqueue(exec(1), req(4.0, 0));
        let none = l.enqueue(exec(2), req(0.0, 0));
        l.admit(&b);
        assert_eq!(l.state(none), LeaseState::Granted);
    }

    #[test]
    fn cancelling_a_daemon_drops_only_its_waiting_reservation() {
        let b = budget(4.0, 0);
        let id = DaemonId::try_new("proj", "tests").unwrap();
        let other = DaemonId::try_new("proj", "web").unwrap();
        let mut l = Ledger::default();
        let running = l.enqueue(Holder::Daemon(id.clone()), req(4.0, 0));
        l.admit(&b);
        let waiting = l.enqueue(Holder::Daemon(id.clone()), req(4.0, 0));
        let other_waiting = l.enqueue(Holder::Daemon(other), req(4.0, 0));
        l.cancel_waiting(|h| matches!(h, Holder::Daemon(d) if *d == id));
        assert_eq!(l.state(running), LeaseState::Granted);
        assert_eq!(l.state(waiting), LeaseState::Gone);
        assert_eq!(l.state(other_waiting), LeaseState::Queued { ahead: 0 });
    }

    #[test]
    fn reaping_frees_the_reservations_of_exec_processes_that_are_gone() {
        let b = budget(4.0, 0);
        let mut l = Ledger::default();
        let dead = l.enqueue(exec(1), req(4.0, 0));
        l.admit(&b);
        let alive = l.enqueue(exec(2), req(4.0, 0));
        assert!(l.reap(|pid, _| pid == 2, Duration::from_secs(30)));
        l.admit(&b);
        assert_eq!(l.state(dead), LeaseState::Gone);
        assert_eq!(l.state(alive), LeaseState::Granted);
    }

    #[test]
    fn reaping_drops_exec_waiters_that_stopped_asking() {
        let b = budget(4.0, 0);
        let mut l = Ledger::default();
        l.enqueue(exec(1), req(4.0, 0));
        l.admit(&b);
        let quiet = l.enqueue(exec(2), req(4.0, 0));
        l.reap(|_, _| true, Duration::ZERO);
        assert_eq!(l.state(quiet), LeaseState::Gone);
    }

    #[test]
    fn only_changes_move_the_version_that_wakes_waiters() {
        let b = budget(4.0, 0);
        let mut l = Ledger::default();
        l.enqueue(exec(1), req(4.0, 0));
        l.admit(&b);
        let waiting = l.enqueue(exec(2), req(4.0, 0));
        let v = l.version;
        // Looking, and a waiter checking in, change nothing for anyone.
        l.state(waiting);
        l.touch(waiting);
        assert!(!l.admit(&b));
        assert!(!l.release(999));
        assert!(!l.reap(|_, _| true, Duration::from_secs(30)));
        assert_eq!(l.version, v);
        assert!(l.release(waiting));
        assert_ne!(l.version, v);
    }

    #[test]
    fn reaping_frees_an_exec_reservation_whose_pid_was_reused() {
        let b = budget(4.0, 0);
        let mut l = Ledger::default();
        let reused = l.enqueue_exec(exec(1), req(4.0, 0), Some(100));
        l.admit(&b);
        // PID 1 runs, but it is another process: its start token differs.
        let alive = |pid: u32, start: Option<u64>| pid == 1 && start.is_none_or(|t| t == 200);
        assert!(l.reap(alive, Duration::from_secs(30)));
        assert_eq!(l.state(reused), LeaseState::Gone);
    }

    #[test]
    fn a_restored_reservation_counts_against_the_budget_at_once() {
        let b = budget(4.0, 0);
        let mut l = Ledger::default();
        let id = DaemonId::try_new("proj", "tests").unwrap();
        let restored = l.insert_granted(Holder::Daemon(id), req(4.0, 0));
        let next = l.enqueue(exec(1), req(1.0, 0));
        l.admit(&b);
        assert_eq!(l.state(restored), LeaseState::Granted);
        assert_eq!(l.state(next), LeaseState::Queued { ahead: 0 });
    }

    // Uses `sleep` for a second process.
    #[cfg(unix)]
    #[test]
    fn surviving_daemons_keep_their_reservations_until_adopted_or_replaced() {
        let cpu = |n: f64| Resources {
            cpu: Some(crate::config_types::CpuCores(n)),
            memory: None,
        };
        let alive = DaemonId::try_new("proj", "alive").unwrap();
        let dead = DaemonId::try_new("proj", "dead").unwrap();
        let replaced = DaemonId::try_new("proj", "replaced").unwrap();
        let me = std::process::id();
        let mut old_run = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .unwrap();
        restore_surviving([
            (alive.clone(), me, None, cpu(2.0)),
            // No such process: nothing to restore.
            (dead.clone(), u32::MAX - 1, None, cpu(2.0)),
            (replaced.clone(), old_run.id(), None, cpu(1.0)),
        ]);
        let holders = |s: ResourceSnapshot| -> Vec<Holder> {
            s.granted.into_iter().map(|r| r.holder).collect()
        };
        let held = holders(snapshot());
        assert!(held.contains(&Holder::Daemon(alive.clone())));
        assert!(held.contains(&Holder::Daemon(replaced.clone())));
        assert!(!held.contains(&Holder::Daemon(dead)));

        // Adoption takes the lease only for the same process.
        assert!(take_restored(&alive, me + 1).is_none());
        let adopted = take_restored(&alive, me).expect("restored lease");
        // A new start keeps the share of a previous run still going...
        forget_restored(&replaced);
        assert!(holders(snapshot()).contains(&Holder::Daemon(replaced.clone())));
        // ...and drops it once that run is gone.
        old_run.kill().unwrap();
        old_run.wait().unwrap();
        forget_restored(&replaced);
        let held = holders(snapshot());
        assert!(held.contains(&Holder::Daemon(alive.clone())));
        assert!(!held.contains(&Holder::Daemon(replaced)));
        drop(adopted);
        assert!(!holders(snapshot()).contains(&Holder::Daemon(alive)));
    }

    // Uses `sleep` for a second process.
    #[cfg(unix)]
    #[test]
    fn a_previous_run_still_going_is_reported_and_keeps_its_share() {
        let cpu = |n: f64| Resources {
            cpu: Some(crate::config_types::CpuCores(n)),
            memory: None,
        };
        let live = DaemonId::try_new("proj", "live").unwrap();
        let gone = DaemonId::try_new("proj", "gone").unwrap();
        let mut live_run = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .unwrap();
        let mut gone_run = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .unwrap();
        restore_surviving([
            (live.clone(), live_run.id(), None, cpu(2.0)),
            (gone.clone(), gone_run.id(), None, cpu(2.0)),
        ]);
        gone_run.kill().unwrap();
        gone_run.wait().unwrap();

        assert_eq!(restored_still_running(&live), Some(live_run.id()));
        assert_eq!(restored_still_running(&gone), None);
        // A new start's `forget_restored` leaves the live run's share alone.
        forget_restored(&live);
        assert!(
            snapshot()
                .granted
                .iter()
                .any(|r| r.holder == Holder::Daemon(live.clone()))
        );

        live_run.kill().unwrap();
        live_run.wait().unwrap();
        forget_restored(&live);
        assert_eq!(restored_still_running(&live), None);
    }

    #[cfg(unix)]
    #[test]
    fn an_exited_but_unreaped_process_is_not_alive() {
        let mut child = std::process::Command::new("true").spawn().unwrap();
        let pid = child.id();
        let start_time = crate::procs::PROCS.start_time(pid);
        // Not waited for, so it lingers as a zombie with its PID and token.
        let deadline = Instant::now() + Duration::from_secs(5);
        while process_alive(pid, start_time) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(!process_alive(pid, start_time));
        child.wait().unwrap();
    }

    #[test]
    fn cores_are_shown_without_trailing_zeros() {
        assert_eq!(format_cores(4.0), "4");
        assert_eq!(format_cores(0.5), "0.5");
        assert_eq!(format_cores(1.25), "1.25");
    }

    #[test]
    fn elapsed_times_use_minutes_then_hours() {
        assert_eq!(format_elapsed(0), "00:00");
        assert_eq!(format_elapsed(154), "02:34");
        assert_eq!(format_elapsed(5025), "01:23:45");
    }

    #[test]
    fn named_exec_holders_use_the_given_name() {
        let holder = Holder::Exec {
            pid: 7,
            label: "bun run test".to_string(),
            name: Some("wt2/app-tests".to_string()),
        };
        assert_eq!(holder.to_string(), "wt2/app-tests (pid 7)");
    }

    #[test]
    fn queue_reason_names_the_shortage_and_fifo() {
        let snapshot = ResourceSnapshot {
            budget: Budget {
                cpu: Some(14.0),
                memory: Some(40 * GB),
            },
            used: req(12.0, 16 * GB),
            granted: vec![],
            queued: vec![
                ReservationInfo {
                    lease: 1,
                    holder: exec(1),
                    request: req(8.0, 10 * GB),
                    since: 0,
                    granted_at: None,
                },
                ReservationInfo {
                    lease: 2,
                    holder: exec(2),
                    request: req(2.0, 0),
                    since: 0,
                    granted_at: None,
                },
            ],
        };
        let reason = snapshot.queue_reason().unwrap();
        assert!(reason.contains("#1 needs 8 cpu, 2 available"), "{reason}");
        assert!(reason.contains("FIFO"), "{reason}");
    }

    #[test]
    fn holding_duration_starts_when_the_reservation_is_granted() {
        let b = budget(4.0, 0);
        let mut l = Ledger::default();
        l.enqueue(exec(1), req(4.0, 0));
        l.admit(&b);
        let waiting = l.enqueue(exec(2), req(4.0, 0));
        let queued = l.snapshot(&b);
        assert!(queued.queued[0].granted_at.is_none());
        assert!(queued.granted[0].granted_at.is_some());
        l.release(queued.granted[0].lease);
        l.admit(&b);
        let granted = l.snapshot(&b);
        assert_eq!(granted.granted[0].lease, waiting);
        assert!(granted.granted[0].granted_at.unwrap() >= granted.granted[0].since);
    }
}
