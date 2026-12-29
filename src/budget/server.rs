//! The budget service: `pitchfork budget serve`.
//!
//! Started as root by systemd or launchd. It makes its directory and socket,
//! then gives up root for an account of its own for good. It starts no
//! processes and writes one file, what it needs to know after a restart.

use crate::Result;
use crate::budget::config::{Config, Paths};
use crate::budget::ledger::{Holder, Ledger, Rules, Saved};
use crate::budget::process;
use crate::budget::protocol::{
    Amount, FEATURES, Failure, Hello, LeaseStatus, MAX_LINE, Op, PROTOCOL, State, code,
};
use miette::{Context, IntoDiagnostic, bail};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::watch;

/// The account the service runs as.
pub const SERVICE_ACCOUNT: &str = "_pitchfork";

/// How often holders are checked, besides being watched where possible.
const CHECK_INTERVAL: Duration = Duration::from_secs(1);

/// Connections one account may have open.
const MAX_CONNECTIONS: usize = 256;

/// Requests an account may make per second before they are slowed down.
const REQUESTS_PER_SECOND: u32 = 200;

/// Processes watched at once, well below the limit on open files. The others
/// are only checked.
#[cfg(target_os = "linux")]
const MAX_WATCHES: usize = 4096;

/// How long a client may take to read a reply.
const SEND_TIMEOUT: Duration = Duration::from_secs(10);

/// Run the service until it is killed.
pub async fn serve(paths: Paths) -> Result<()> {
    let config = Config::read(&paths.config)?;
    let rules = rules(&config)?;
    raise_file_limit();

    let identity = Identity::choose()?;
    make_dir(&paths.dir, 0o755)?;
    make_dir(&paths.state_dir(), 0o700)?;
    identity.own(&paths.state_dir())?;

    // Held until the process ends, however it ends.
    let lock_path = paths.state_dir().join("lock");
    let lock = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        // Root opens this in a directory that the service's account owns.
        .custom_flags(libc::O_NOFOLLOW)
        .open(&lock_path)
        .into_diagnostic()
        .wrap_err_with(|| format!("cannot create {}", lock_path.display()))?;
    if lock.try_lock().is_err() {
        bail!(
            "another budget service is already running in {}",
            paths.dir.display()
        );
    }

    let listener = bind(&paths.socket(), config.group.as_deref())?;
    identity.assume()?;

    let boot = boot_id();
    let state_file = paths.state_dir().join("leases.json");
    let ledger = match load(&state_file, &boot) {
        Some(saved) => Ledger::restore(rules, saved, Instant::now()),
        None => Ledger::new(rules),
    };
    let service = Arc::new(Service {
        ledger: Mutex::new(ledger),
        version: watch::Sender::new(0),
        written: watch::Sender::new(0),
        state_file,
        boot,
        accounts: Mutex::default(),
        #[cfg(target_os = "linux")]
        watched: Mutex::default(),
        names: Mutex::default(),
        measured: Mutex::default(),
    });
    // Drops what ended while the service was away, and grants what fits now,
    // which may be more if the budget was raised.
    service.reap().await;
    service.watch_holders();
    tokio::spawn(write_changes(service.clone()));
    tokio::spawn(check(service.clone()));

    say(&format!(
        "budget service {} listening on {}",
        env!("CARGO_PKG_VERSION"),
        paths.socket().display()
    ));
    loop {
        match listener.accept().await {
            Ok((stream, _)) => {
                let service = service.clone();
                tokio::spawn(async move { serve_connection(service, stream).await });
            }
            Err(e) => {
                say(&format!("cannot accept a connection: {e}"));
                // Out of file descriptors, most likely: let some close.
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
        }
    }
}

/// The service's log is what it prints; systemd and launchd keep it.
fn say(message: &str) {
    eprintln!("{message}");
}

fn rules(config: &Config) -> Result<Rules> {
    let mut exceptions = BTreeMap::new();
    for (name, account) in &config.accounts {
        match nix::unistd::User::from_name(name).into_diagnostic()? {
            Some(user) => {
                exceptions.insert(user.uid.as_raw(), account.share);
            }
            // It may be created later, and must not keep the service down.
            None => say(&format!(
                "ignoring the share for {name}: there is no such account"
            )),
        }
    }
    Ok(Rules {
        budget: config.budget()?,
        account_share: config.account_share,
        exceptions,
    })
}

/// Create `dir` if it is missing, and make sure nobody else controls it.
fn make_dir(dir: &Path, mode: u32) -> Result<()> {
    let result = (|| {
        match std::fs::create_dir(dir) {
            Err(e) if e.kind() != std::io::ErrorKind::AlreadyExists => return Err(e),
            _ => {}
        }
        std::fs::symlink_metadata(dir)
    })();
    let meta = result
        .into_diagnostic()
        .wrap_err_with(|| format!("cannot create {}", dir.display()))?;
    let allowed = [
        nix::unistd::geteuid().as_raw(),
        // Handed to the service's account by an earlier start.
        nix::unistd::User::from_name(SERVICE_ACCOUNT)
            .ok()
            .flatten()
            .map_or(0, |u| u.uid.as_raw()),
    ];
    if !meta.is_dir() || !allowed.contains(&meta.uid()) {
        bail!("{} belongs to another account", dir.display());
    }
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(mode)).into_diagnostic()
}

/// Bind the socket, for everyone or for the members of one group. Connecting
/// takes write permission on it, so the kernel enforces that.
fn bind(path: &Path, group: Option<&str>) -> Result<UnixListener> {
    let gid = match group {
        Some(name) => match nix::unistd::Group::from_name(name).into_diagnostic()? {
            Some(group) => Some(group.gid),
            None => {
                bail!("there is no group {name}");
            }
        },
        None => None,
    };
    let _ = std::fs::remove_file(path);
    // Closed to others until its group is set.
    // SAFETY: umask only sets a process attribute, and no other thread is
    // creating files this early.
    let old = unsafe { libc::umask(0o177) };
    let listener = UnixListener::bind(path);
    // SAFETY: as above.
    unsafe { libc::umask(old) };
    let listener = listener
        .into_diagnostic()
        .wrap_err_with(|| format!("cannot listen on {}", path.display()))?;
    if gid.is_some() {
        std::os::unix::fs::chown(path, None, gid.map(|g| g.as_raw())).into_diagnostic()?;
    }
    let mode = if gid.is_some() { 0o660 } else { 0o666 };
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).into_diagnostic()?;
    Ok(listener)
}

/// Whom to run as.
enum Identity {
    /// Started without root: stay as is.
    Same,
    Service {
        uid: nix::unistd::Uid,
        gid: nix::unistd::Gid,
    },
}

impl Identity {
    fn choose() -> Result<Self> {
        if !nix::unistd::geteuid().is_root() {
            return Ok(Self::Same);
        }
        match nix::unistd::User::from_name(SERVICE_ACCOUNT).into_diagnostic()? {
            Some(user) if !user.uid.is_root() => Ok(Self::Service {
                uid: user.uid,
                gid: user.gid,
            }),
            _ => {
                bail!(
                    "there is no account {SERVICE_ACCOUNT} to run as; `pitchfork budget enable` creates it"
                );
            }
        }
    }

    fn own(&self, path: &Path) -> Result<()> {
        match self {
            Self::Same => Ok(()),
            Self::Service { uid, gid } => {
                std::os::unix::fs::chown(path, Some(uid.as_raw()), Some(gid.as_raw()))
                    .into_diagnostic()
            }
        }
    }

    /// Give up root, for good.
    fn assume(&self) -> Result<()> {
        let Self::Service { uid, gid } = self else {
            return Ok(());
        };
        // SAFETY: plain system calls on this process's own identity.
        let dropped = unsafe {
            libc::setgroups(0, std::ptr::null()) == 0
                && libc::setgid(gid.as_raw()) == 0
                && libc::setuid(uid.as_raw()) == 0
        };
        if !dropped {
            return Err(std::io::Error::last_os_error())
                .into_diagnostic()
                .wrap_err("cannot give up root");
        }
        // SAFETY: as above.
        if unsafe { libc::setuid(0) } == 0 {
            bail!("root was not given up");
        }
        Ok(())
    }
}

/// One descriptor per connection and per watched process: the default limit,
/// 256 on macOS, is too low.
fn raise_file_limit() {
    let mut limit = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: `limit` is valid for both calls.
    unsafe {
        if libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) == 0 {
            // macOS refuses "unlimited" here.
            limit.rlim_cur = limit.rlim_max.min(10_240);
            libc::setrlimit(libc::RLIMIT_NOFILE, &limit);
        }
    }
}

/// Names the current boot. On Linux start times count from the boot, so
/// leases of an earlier one must not be taken over.
fn boot_id() -> String {
    std::fs::read_to_string("/proc/sys/kernel/random/boot_id")
        .map(|id| id.trim().to_string())
        .unwrap_or_default()
}

fn load(path: &Path, boot: &str) -> Option<Saved> {
    let text = match std::fs::read(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return None,
        Err(e) => {
            say(&format!("cannot read {}: {e}", path.display()));
            return None;
        }
    };
    match serde_json::from_slice::<Saved>(&text) {
        Ok(saved) if saved.boot == boot => Some(saved),
        Ok(_) => None,
        Err(e) => {
            say(&format!(
                "starting without earlier reservations, {} is damaged: {e}",
                path.display()
            ));
            None
        }
    }
}

/// What is counted for each account that has connections.
#[derive(Debug)]
struct Activity {
    connections: usize,
    /// Requests since `window` began.
    requests: u32,
    window: Instant,
}

struct Service {
    ledger: Mutex<Ledger>,
    /// Counts the changes to `ledger`, and only moves while that is locked.
    version: watch::Sender<u64>,
    /// The version that is written down. Nobody may hear of a later one: told
    /// of it, they would rely on what a next run does not know.
    written: watch::Sender<u64>,
    state_file: PathBuf,
    boot: String,
    accounts: Mutex<HashMap<u32, Activity>>,
    /// Processes with a task waiting for them to end. Locked after `ledger`.
    #[cfg(target_os = "linux")]
    watched: Mutex<HashMap<Holder, tokio::task::AbortHandle>>,
    names: Mutex<HashMap<u32, String>>,
    measured: Mutex<Option<Amount>>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

impl Service {
    /// Change the ledger and grant what fits then. Wait for [`Self::saved`]
    /// before telling anyone.
    fn change<R>(&self, f: impl FnOnce(&mut Ledger) -> (bool, R)) -> R {
        let mut ledger = lock(&self.ledger);
        let (changed, result) = f(&mut ledger);
        // Always, since some requests can be granted only after a while.
        if ledger.admit(unix_now(), Instant::now()) || changed {
            #[cfg(target_os = "linux")]
            self.stop_watching_others(&ledger);
            self.version.send_modify(|n| *n += 1);
        }
        result
    }

    /// Wait until all changes up to `version` are written down.
    async fn saved(&self, version: u64) {
        // Fails only without a sender, and that is in `self`.
        let _ = self.written.subscribe().wait_for(|n| *n >= version).await;
    }

    /// Write the ledger down, and return which version it was. Replaces the
    /// file in one step, so that a service killed at any point leaves a
    /// complete one.
    fn write(&self) -> std::io::Result<u64> {
        let (saved, version) = {
            let ledger = lock(&self.ledger);
            (ledger.save(&self.boot), *self.version.borrow())
        };
        let new = self.state_file.with_extension("new");
        std::fs::write(&new, serde_json::to_vec(&saved)?)?;
        std::fs::rename(&new, &self.state_file)?;
        Ok(version)
    }

    async fn reap(&self) {
        // A holder can have several leases: look each one up once. Done
        // without holding up requests, which cannot bring a process back.
        let holders: HashSet<Holder> = lock(&self.ledger).holders().collect();
        let ended = blocking(move || {
            holders
                .into_iter()
                .filter(|h| !process::is_running(h.pid, h.start))
                .collect::<HashSet<Holder>>()
        })
        .await;
        self.change(|l| (l.reap(|h| !ended.contains(&h), Instant::now()), ()));
    }

    /// Notice the end of processes as it happens rather than at the next
    /// check. Linux only: macOS has no notice that is known to arrive for
    /// other accounts' processes.
    fn watch_holders(self: &Arc<Self>) {
        #[cfg(target_os = "linux")]
        {
            let holders: Vec<Holder> = lock(&self.ledger).holders().collect();
            for holder in holders {
                self.watch(holder);
            }
        }
    }

    /// Stop watching processes that hold nothing any more. Each watch takes a
    /// file descriptor, and those must not run out.
    #[cfg(target_os = "linux")]
    fn stop_watching_others(&self, ledger: &Ledger) {
        let holders: HashSet<Holder> = ledger.holders().collect();
        lock(&self.watched).retain(|holder, task| {
            let keep = holders.contains(holder);
            if !keep {
                task.abort();
            }
            keep
        });
    }

    #[cfg(target_os = "linux")]
    fn watch(self: &Arc<Self>, holder: Holder) {
        use std::os::fd::{FromRawFd, OwnedFd};
        // Kept until the watch is registered: the lease may have ended by now,
        // and if it ends later, that finds the watch and stops it.
        let ledger = lock(&self.ledger);
        if !ledger.holders().any(|h| h == holder) {
            return;
        }
        // Kept until the task is in there, so that it cannot end before.
        let mut watched = lock(&self.watched);
        if watched.contains_key(&holder) || watched.len() >= MAX_WATCHES {
            return;
        }
        let service = self.clone();
        let task = tokio::spawn(async move {
            // SAFETY: pidfd_open takes a process ID and flags, and returns a
            // new descriptor that nothing else owns.
            let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, holder.pid, 0) };
            if fd >= 0 {
                // SAFETY: as above.
                let fd = unsafe { OwnedFd::from_raw_fd(fd as i32) };
                // Opened for whichever process has the ID now.
                if blocking(move || process::is_running(holder.pid, holder.start)).await {
                    // SAFETY: the descriptor is owned by what is registered,
                    // so it stays open and the same for as long.
                    if let Ok(fd) = unsafe { tokio::io::unix::AsyncFd::register(fd) } {
                        let _ = fd.readable().await;
                    }
                }
                service.reap().await;
            }
            // Without a descriptor (an older kernel) the check finds it.
            // Another watch may have taken the place of this one by now.
            let mut watched = lock(&service.watched);
            if watched.get(&holder).map(|task| task.id()) == tokio::task::try_id() {
                watched.remove(&holder);
            }
        });
        watched.insert(holder, task.abort_handle());
    }

    fn name(&self, uid: u32) -> String {
        lock(&self.names)
            .entry(uid)
            .or_insert_with(|| {
                nix::unistd::User::from_uid(uid.into())
                    .ok()
                    .flatten()
                    .map_or_else(|| uid.to_string(), |user| user.name)
            })
            .clone()
    }

    /// Count a request of `uid`, and say whether it has made too many.
    fn too_fast(&self, uid: u32) -> bool {
        let mut accounts = lock(&self.accounts);
        let Some(activity) = accounts.get_mut(&uid) else {
            return false;
        };
        if activity.window.elapsed() >= Duration::from_secs(1) {
            activity.window = Instant::now();
            activity.requests = 0;
        }
        activity.requests = activity.requests.saturating_add(1);
        activity.requests > REQUESTS_PER_SECOND
    }
}

/// Run `f`, which uses files, where that holds up no other task.
async fn blocking<R: Send + 'static>(f: impl FnOnce() -> R + Send + 'static) -> R {
    match tokio::task::spawn_blocking(f).await {
        Ok(result) => result,
        Err(e) => std::panic::resume_unwind(e.into_panic()),
    }
}

/// Write changes down as they come. Those made during one write share the
/// next, so a slow disk does not add up.
async fn write_changes(service: Arc<Service>) {
    let mut version = service.version.subscribe();
    let mut written = 0;
    // Fails only without a sender, and that is in `service`.
    while version.wait_for(|n| *n > written).await.is_ok() {
        let writer = service.clone();
        match blocking(move || writer.write()).await {
            Ok(version) => written = version,
            Err(e) => {
                // To clients the service is not running now, and they come
                // back to the next run, which knows all they have heard of.
                say(&format!(
                    "stopping, cannot write {}: {e}",
                    service.state_file.display()
                ));
                std::process::exit(1);
            }
        }
        service.written.send_replace(written);
    }
}

fn is_lease_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Look after holders that end unnoticed and clients that do not come back,
/// and measure what the machine uses.
async fn check(service: Arc<Service>) {
    let mut system = sysinfo::System::new().ok();
    let mut interval = tokio::time::interval(CHECK_INTERVAL);
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    // CPU use is measured between two readings.
    let mut readings = 0u64;
    loop {
        interval.tick().await;
        service.reap().await;
        let Some(mut now) = system.take() else {
            continue;
        };
        if readings % 2 == 0 {
            now = blocking(move || {
                now.refresh_cpu_usage();
                now.refresh_memory();
                now
            })
            .await;
            if readings > 0 {
                let cores = f64::from(now.global_cpu_usage()) / 100.0 * now.cpus().len() as f64;
                *lock(&service.measured) = Some(Amount {
                    cpu: (cores * 10.0).round() / 10.0,
                    memory: now.total_memory().saturating_sub(now.available_memory()),
                });
            }
        }
        system = Some(now);
        readings += 1;
    }
}

/// One client. What it follows is let go of when it ends, however it ends.
struct Connection {
    service: Arc<Service>,
    uid: u32,
    /// The process that connected, if the kernel says.
    pid: Option<u32>,
    greeted: bool,
    /// Leases of which it hears, and what it last heard.
    following: HashMap<String, LeaseStatus>,
}

enum Reply {
    /// Tells of the ledger, so it must wait for that to be written down.
    Ledger(Value),
    /// Tells only that the service is there, which must not wait for a disk.
    Alive(Value),
}

impl Drop for Connection {
    fn drop(&mut self) {
        let following: Vec<String> = self.following.drain().map(|(id, _)| id).collect();
        self.service.change(|l| {
            for id in following {
                l.unfollow(&id, self.uid, Instant::now());
            }
            (false, ())
        });
        let mut accounts = lock(&self.service.accounts);
        if let Some(activity) = accounts.get_mut(&self.uid) {
            activity.connections -= 1;
            if activity.connections == 0 {
                accounts.remove(&self.uid);
            }
        }
    }
}

async fn serve_connection(service: Arc<Service>, mut stream: UnixStream) {
    let Ok(peer) = stream.peer_cred() else {
        return;
    };
    let uid = peer.uid();
    let full = {
        let mut accounts = lock(&service.accounts);
        let activity = accounts.entry(uid).or_insert_with(|| Activity {
            connections: 0,
            requests: 0,
            window: Instant::now(),
        });
        activity.connections += 1;
        activity.connections > MAX_CONNECTIONS
    };
    let mut written = service.written.subscribe();
    let mut connection = Connection {
        service,
        uid,
        pid: peer.pid().and_then(|pid| u32::try_from(pid).ok()),
        greeted: false,
        following: HashMap::new(),
    };
    if full {
        let failure = Failure::new(code::TOO_MANY, "this account has too many connections open");
        let _ = send(&mut stream, &json!({"id": Value::Null, "error": failure})).await;
        return;
    }

    let mut buffer = Vec::new();
    // Events and the version each is from, until that is written down.
    let mut unsent: VecDeque<(u64, Value)> = VecDeque::new();
    loop {
        while let Some(end) = buffer.iter().position(|b| *b == b'\n') {
            if end > MAX_LINE {
                return;
            }
            let line: Vec<u8> = buffer.drain(..=end).collect();
            if connection.service.too_fast(uid) {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            let Some(reply) = connection.answer(&line).await else {
                return;
            };
            if let Reply::Ledger(_) = reply {
                let version = *connection.service.version.borrow();
                connection.service.saved(version).await;
                // News from before it, which must not arrive after it.
                if send_events(&mut stream, &mut unsent, version)
                    .await
                    .is_err()
                {
                    return;
                }
            }
            let (Reply::Ledger(reply) | Reply::Alive(reply)) = reply;
            if send(&mut stream, &reply).await.is_err() {
                return;
            }
        }
        if buffer.len() > MAX_LINE {
            return;
        }
        // Both can be dropped halfway without losing anything.
        tokio::select! {
            read = stream.read_buf(&mut buffer) => match read {
                Ok(0) | Err(_) => return,
                Ok(_) => {}
            },
            Ok(()) = written.changed() => {
                let (events, version) = connection.news();
                unsent.extend(events.into_iter().map(|e| (version, e)));
                // The rest is sent after a write to come. Waiting for that
                // here would leave requests unanswered.
                let done = *written.borrow();
                if send_events(&mut stream, &mut unsent, done).await.is_err() {
                    return;
                }
            }
        }
    }
}

/// Send the events that are from `version` or before.
async fn send_events(
    stream: &mut UnixStream,
    unsent: &mut VecDeque<(u64, Value)>,
    version: u64,
) -> std::io::Result<()> {
    while let Some((_, event)) = unsent.pop_front_if(|(v, _)| *v <= version) {
        send(stream, &event).await?;
    }
    Ok(())
}

async fn send(stream: &mut UnixStream, message: &Value) -> std::io::Result<()> {
    let line = format!("{message}\n");
    tokio::time::timeout(SEND_TIMEOUT, stream.write_all(line.as_bytes())).await?
}

impl Connection {
    /// Answer one line. `None` if it is no request, which ends the
    /// connection: there is nothing to match an answer to.
    async fn answer(&mut self, line: &[u8]) -> Option<Reply> {
        let request: Value = serde_json::from_slice(line).ok()?;
        let id = request.get("id")?.clone();
        let mut ledger = false;
        let result = match serde_json::from_value::<Op>(request.clone()) {
            Ok(op) => {
                ledger = !matches!(op, Op::Hello { .. });
                self.perform(op).await
            }
            Err(e) => {
                let op = request.get("op").and_then(Value::as_str).unwrap_or("");
                Err(if op == "hello" || FEATURES.contains(&op) {
                    Failure::new(code::INVALID, e.to_string())
                } else {
                    Failure::new(code::UNSUPPORTED, format!("unknown operation {op:?}"))
                })
            }
        };
        let reply = match result {
            Ok(ok) => json!({"id": id, "ok": ok}),
            Err(error) => json!({"id": id, "error": error}),
        };
        Some(if ledger {
            Reply::Ledger(reply)
        } else {
            Reply::Alive(reply)
        })
    }

    async fn perform(&mut self, op: Op) -> Result<Value, Failure> {
        if !self.greeted && !matches!(op, Op::Hello { .. }) {
            return Err(Failure::new(code::INVALID, "hello must come first"));
        }
        let uid = self.uid;
        match op {
            Op::Hello { protocol, pid } => {
                if protocol != PROTOCOL {
                    return Err(Failure::new(
                        code::INCOMPATIBLE,
                        format!("this service speaks protocol {PROTOCOL}, not {protocol}"),
                    ));
                }
                if self.pid.is_some_and(|known| known != pid) {
                    return Err(Failure::new(
                        code::UNSUPPORTED,
                        "clients in a container with its own process IDs are not supported",
                    ));
                }
                self.greeted = true;
                Ok(json!(Hello {
                    protocol: PROTOCOL,
                    version: env!("CARGO_PKG_VERSION").to_string(),
                    features: FEATURES.iter().map(ToString::to_string).collect(),
                }))
            }
            Op::Reserve {
                lease,
                label,
                cpu,
                memory,
                pid,
                start,
            } => {
                let holder = self.holder(pid, start).await?;
                let id = match lease {
                    Some(id) if is_lease_id(&id) => id,
                    Some(_) => {
                        return Err(Failure::new(
                            code::INVALID,
                            "the ID for a lease must be 32 lowercase hexadecimal digits",
                        ));
                    }
                    None => uuid::Uuid::new_v4().simple().to_string(),
                };
                let asked = Amount { cpu, memory };
                let again = self.following.contains_key(&id);
                let status = self.service.change(|l| {
                    // Asked before, and the answer did not arrive.
                    if l.claim(&id, uid, None) {
                        if again {
                            l.unfollow(&id, uid, Instant::now());
                        }
                        l.admit(unix_now(), Instant::now());
                        return (true, Ok(l.status(&id, uid)));
                    }
                    let result = l.reserve(id.clone(), uid, &label, holder, asked, unix_now());
                    // Granted here, so that the answer says so.
                    // What this grants to others counts as well.
                    let granted = l.admit(unix_now(), Instant::now());
                    let changed = granted || result.is_ok();
                    (changed, result.map(|()| l.status(&id, uid)))
                })?;
                Ok(self.follow(status, holder))
            }
            Op::Claim { lease, pid, start } => {
                let holder = match pid {
                    Some(pid) => Some(self.holder(pid, start).await?),
                    None => None,
                };
                let again = self.following.contains_key(&lease);
                let status = self.service.change(|l| {
                    let found = l.claim(&lease, uid, holder);
                    if found && again {
                        // Counted already.
                        l.unfollow(&lease, uid, Instant::now());
                    }
                    let granted = l.admit(unix_now(), Instant::now());
                    (found || granted, found.then(|| l.status(&lease, uid)))
                });
                let status = status.ok_or_else(|| {
                    Failure::new(code::LEASE_LOST, "there is no such reservation any more")
                })?;
                match holder {
                    Some(holder) => Ok(self.follow(status, holder)),
                    None => {
                        self.following.insert(lease, status.clone());
                        Ok(json!(status))
                    }
                }
            }
            Op::Release { lease } => {
                self.following.remove(&lease);
                let existed = self.service.change(|l| {
                    let existed = l.release(&lease, uid);
                    (existed, existed)
                });
                Ok(json!({"released": existed}))
            }
            Op::Snapshot => {
                let mut snapshot =
                    lock(&self.service.ledger).snapshot(uid, |uid| self.service.name(uid));
                snapshot.measured = *lock(&self.service.measured);
                Ok(json!(snapshot))
            }
        }
    }

    fn follow(&mut self, status: LeaseStatus, holder: Holder) -> Value {
        #[cfg(target_os = "linux")]
        self.service.watch(holder);
        #[cfg(not(target_os = "linux"))]
        let _ = holder;
        let answer = json!(status);
        self.following.insert(status.lease.clone(), status);
        answer
    }

    /// The process a lease is to belong to: a running one of this account.
    async fn holder(&self, pid: u32, start: Option<u64>) -> Result<Holder, Failure> {
        let refuse = |why: String| Err(Failure::new(code::HOLDER, why));
        match blocking(move || process::lookup(pid)).await {
            Ok(Some(p)) if p.exited || start.is_some_and(|start| start != p.start) => {
                refuse(format!("process {pid} has ended"))
            }
            Ok(Some(p)) if self.uid != 0 && ![p.real_uid, p.effective_uid].contains(&self.uid) => {
                refuse(format!("process {pid} belongs to another account"))
            }
            Ok(Some(p)) => Ok(Holder {
                pid,
                start: p.start,
            }),
            Ok(None) => refuse(format!("there is no process {pid}")),
            Err(e) => refuse(format!("cannot look up process {pid}: {e}")),
        }
    }

    /// Events for what changed about the leases followed here, and the version
    /// they are from.
    fn news(&mut self) -> (Vec<Value>, u64) {
        let ledger = lock(&self.service.ledger);
        let mut events = Vec::new();
        self.following.retain(|id, last| {
            let status = ledger.status(id, self.uid);
            if status != *last {
                let mut event = json!(status);
                event["event"] = json!("lease");
                events.push(event);
                *last = status;
            }
            last.state != State::Gone
        });
        (events, *self.service.version.borrow())
    }
}
