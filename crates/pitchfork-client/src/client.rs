use crate::connection::{Connection, default_socket};
use crate::types::{LeaseId, Request, Server, Snapshot, State};
use crate::wire::{Op, Status};
use crate::{Error, Result};
use serde::de::IgnoredAny;
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// How long the service may take to answer unless chosen otherwise.
const TIMEOUT: Duration = Duration::from_secs(5);

/// How long to wait between attempts to reach a service that is away, and the
/// least that each attempt gets.
const RETRY: Duration = Duration::from_millis(100);

/// Where the service is and how long it may take. See [`Client::builder`].
#[derive(Debug, Clone)]
pub struct ClientBuilder {
    socket: Option<PathBuf>,
    timeout: Duration,
}

impl ClientBuilder {
    /// Use the service that listens at `path`, instead of the machine's.
    pub fn socket(mut self, path: impl Into<PathBuf>) -> Self {
        self.socket = Some(path.into());
        self
    }

    /// How long a call may take to connect and get its answer. 5 seconds
    /// unless set.
    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// See [`Client::connect`].
    pub fn connect(self) -> Result<Client> {
        let socket = self.socket.unwrap_or_else(default_socket);
        let connection = Connection::open(&socket, after(self.timeout))?;
        Ok(Client {
            socket,
            timeout: self.timeout,
            server: connection.server().clone(),
        })
    }
}

/// Knows a budget service that can be reached.
///
/// It keeps no connection open, so it stays usable when the service restarts,
/// and it can be cloned and shared between threads. Each call takes no longer
/// than the [timeout](ClientBuilder::timeout).
#[derive(Debug, Clone)]
pub struct Client {
    socket: PathBuf,
    timeout: Duration,
    server: Server,
}

impl Client {
    /// Connect to the budget service of this machine.
    ///
    /// Fails with [`Error::NotRunning`] if there is none, which is never
    /// started, [`Error::NotPermitted`] if this account may not use it, and
    /// [`Error::Incompatible`] if it is too old or too new for this library.
    pub fn connect() -> Result<Self> {
        Self::builder().connect()
    }

    /// Connect with another socket or timeout.
    pub fn builder() -> ClientBuilder {
        ClientBuilder {
            socket: None,
            timeout: TIMEOUT,
        }
    }

    /// The service, as it was when this connected.
    pub fn server(&self) -> &Server {
        &self.server
    }

    /// Ask for a share. Returns once the service has written the request down,
    /// with a lease that is either granted already or waits in line.
    ///
    /// If this fails with an [`Error::is_temporary`], [`Error::Io`] or
    /// [`Error::Incompatible`], the service may have taken the request and its
    /// answer was lost. The share would then be held for as long as its
    /// [`Holder`](crate::Holder) runs. Make the same request again to get that
    /// lease, or end it with [`Client::release`] and [`Request::id`]. After any
    /// other error nothing is reserved.
    pub fn reserve(&self, request: &Request) -> Result<Lease> {
        self.follow(
            &request.id,
            &Op::Reserve {
                lease: request.id.as_str(),
                label: &request.label,
                cpu: request.amount.cpu,
                memory: request.amount.memory,
                pid: request.holder.pid,
                start: request.holder.start,
            },
            after(self.timeout),
        )
    }

    /// Find a lease again by its ID, waiting or granted, for example in
    /// another process of this account. Fails with [`Error::LeaseLost`] if
    /// there is none.
    pub fn claim(&self, id: &LeaseId) -> Result<Lease> {
        self.claim_by(id, after(self.timeout))
    }

    fn claim_by(&self, id: &LeaseId, deadline: Instant) -> Result<Lease> {
        self.follow(id, &Op::Claim { lease: id.as_str() }, deadline)
    }

    /// End a lease by its ID, whether it waits or is granted. It is no error
    /// if there is none.
    pub fn release(&self, id: &LeaseId) -> Result<()> {
        self.release_by(id, after(self.timeout))
    }

    fn release_by(&self, id: &LeaseId, deadline: Instant) -> Result<()> {
        release(&mut self.open(deadline)?, id, deadline)
    }

    /// The budget, who holds it and who waits.
    pub fn snapshot(&self) -> Result<Snapshot> {
        let deadline = after(self.timeout);
        self.open(deadline)?.request(&Op::Snapshot, deadline)
    }

    fn open(&self, deadline: Instant) -> Result<Connection> {
        Connection::open(&self.socket, deadline)
    }

    fn follow(&self, id: &LeaseId, op: &Op, deadline: Instant) -> Result<Lease> {
        let mut connection = self.open(deadline)?;
        let status: Status = connection.request(op, deadline)?;
        let mut lease = Lease {
            client: self.clone(),
            id: id.clone(),
            state: status.state()?,
            connection: Some(connection),
            away_since: None,
            over: false,
        };
        lease.settle();
        Ok(lease)
    }
}

fn release(connection: &mut Connection, id: &LeaseId, deadline: Instant) -> Result<()> {
    let op = Op::Release { lease: id.as_str() };
    connection.request::<IgnoredAny>(&op, deadline).map(drop)
}

/// The end of `time` from now. Far away rather than overflowing for a time that
/// means forever.
pub fn after(time: Duration) -> Instant {
    let now = Instant::now();
    now.checked_add(time)
        .unwrap_or_else(|| now + Duration::from_secs(365 * 24 * 60 * 60))
}

/// A share of the budget, or a place in line for one.
///
/// **Dropping it does not end it**: a granted lease is held for as long as its
/// [`Holder`](crate::Holder) runs. Call [`Lease::release`]. A waiting one that
/// is dropped is never granted, and leaves the line after half a minute.
#[derive(Debug)]
#[must_use = "a lease that is dropped is still held until its process ends"]
pub struct Lease {
    client: Client,
    id: LeaseId,
    state: State,
    /// Only while it waits: there is no news of a granted lease, and an
    /// account can have more leases than connections.
    connection: Option<Connection>,
    /// Since when the service has been away, while that is being waited for.
    away_since: Option<Instant>,
    /// Released, or found to be gone.
    over: bool,
}

impl Lease {
    /// Its ID, with which it can be [claimed](Client::claim) or
    /// [released](Client::release) elsewhere.
    pub fn id(&self) -> &LeaseId {
        &self.id
    }

    /// Where it stood when last looked at. Does not ask the service.
    pub fn state(&self) -> State {
        self.state
    }

    /// Wait until it is granted or its place in line changes, for `timeout` at
    /// most. Returns where it stands then, and at once if it is granted.
    ///
    /// If the service went away, connecting again gets a tenth of a second
    /// even if `timeout` is shorter, or short waits would never reach it.
    /// [`Lease::poll`] never waits.
    ///
    /// If the service restarts meanwhile, this reconnects and the lease keeps
    /// its place. Fails with an [`Error::is_temporary`] if the service is away
    /// or stuck for longer than the client's
    /// [timeout](ClientBuilder::timeout). Waiting again then tries again: a
    /// place is kept for half a minute.
    pub fn wait(&mut self, timeout: Duration) -> Result<State> {
        let end = Instant::now().checked_add(timeout);
        let left = || end.map_or(Duration::MAX, |end| end - Instant::now().min(end));
        let before = self.state;
        loop {
            let until_check = match self.look() {
                Ok(_) if self.state != before || self.connection.is_none() => {
                    return Ok(self.state);
                }
                Ok(until_check) => until_check,
                Err(Error::Disconnected) => {
                    let away_since = *self.away_since.get_or_insert_with(Instant::now);
                    // About as long as this may take, or it is tried next time.
                    let time = self.client.timeout.min(left().max(RETRY));
                    match self.reconnect_within(time) {
                        Ok(state) if state != before => return Ok(state),
                        Ok(_) => {}
                        Err(e)
                            if !e.is_temporary() || away_since.elapsed() >= self.client.timeout =>
                        {
                            self.away_since = None;
                            return Err(e);
                        }
                        Err(_) if left().is_zero() => return Ok(self.state),
                        Err(_) => std::thread::sleep(RETRY.min(left())),
                    }
                    continue;
                }
                Err(e) => return Err(e),
            };
            if left().is_zero() {
                return Ok(self.state);
            }
            if let Some(connection) = &self.connection {
                connection.sleep(until_check.min(left()))?;
            }
        }
    }

    /// Take in what the service has said, without waiting, and return where
    /// the lease stands.
    ///
    /// Call this when the [handle](Lease::as_fd) can be read, and every few
    /// seconds besides: that is how it notices a service that is stuck. Fails
    /// with [`Error::Disconnected`] when the service went away. Use
    /// [`Lease::reconnect`] then, or [`Lease::wait`].
    pub fn poll(&mut self) -> Result<State> {
        self.look()?;
        Ok(self.state)
    }

    /// Connect again after the service went away, and return where the lease
    /// stands. Tries once. Fails with [`Error::LeaseLost`] if the service does
    /// not know the lease any more.
    ///
    /// For a granted lease this asks whether it is still held.
    pub fn reconnect(&mut self) -> Result<State> {
        self.reconnect_within(self.client.timeout)
    }

    fn reconnect_within(&mut self, timeout: Duration) -> Result<State> {
        if self.over {
            return Err(Error::LeaseLost);
        }
        self.connection = None;
        match self.client.claim_by(&self.id, after(timeout)) {
            Ok(mut found) => {
                self.state = found.state;
                self.connection = found.connection.take();
                self.away_since = None;
                Ok(self.state)
            }
            Err(e) => {
                self.over = matches!(e, Error::LeaseLost);
                Err(e)
            }
        }
    }

    /// End it, so that others can have what it holds. The process that holds
    /// it can go on.
    ///
    /// Calling this again is fine, and needed if it failed with an
    /// [`Error::is_temporary`], or the share is held until its process ends.
    pub fn release(&mut self) -> Result<()> {
        if self.over {
            return Ok(());
        }
        let deadline = after(self.client.timeout);
        let open = match &mut self.connection {
            Some(connection) => release(connection, &self.id, deadline),
            None => Err(Error::Disconnected),
        };
        match open {
            Err(Error::Disconnected) => {
                self.connection = None;
                self.client.release_by(&self.id, deadline)?;
            }
            other => other?,
        }
        self.connection = None;
        self.over = true;
        Ok(())
    }

    /// Leave the line. The same as [`Lease::release`]: if it was granted
    /// meanwhile, that is given back, so nothing is held afterwards.
    pub fn withdraw(&mut self) -> Result<()> {
        self.release()
    }

    /// Can be read when there is news of this lease while it waits, for use
    /// with `poll`, `epoll` or `kqueue`. Call [`Lease::poll`] then. `None` when
    /// there is nothing to wait for, as once it is granted.
    ///
    /// It can be another one after each call that takes `&mut self`.
    #[cfg(unix)]
    pub fn as_fd(&self) -> Option<std::os::fd::BorrowedFd<'_>> {
        self.connection.as_ref().map(std::os::fd::AsFd::as_fd)
    }

    /// Take in news. Returns when to look again at the latest.
    fn look(&mut self) -> Result<Duration> {
        if self.over {
            return Err(Error::LeaseLost);
        }
        if self.state.granted().is_some() {
            return Ok(Duration::MAX);
        }
        let Some(connection) = &mut self.connection else {
            return Err(Error::Disconnected);
        };
        let looked = connection.news().and_then(|news| {
            for status in news.iter().filter(|s| s.lease == self.id.as_str()) {
                self.state = status.state()?;
            }
            connection.check(self.client.timeout)
        });
        if let Err(e) = &looked {
            self.over = matches!(e, Error::LeaseLost);
            self.connection = None;
        }
        self.settle();
        looked
    }

    fn settle(&mut self) {
        if self.state.granted().is_some() {
            self.connection = None;
        }
    }
}
