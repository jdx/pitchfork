//! A blocking client of the budget service.

use crate::budget::config::Paths;
use crate::budget::process;
use crate::budget::protocol::{
    Amount, Failure, Hello, LeaseStatus, MAX_LINE, Op, PROTOCOL, Snapshot, code,
};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::io::{ErrorKind, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::{Duration, Instant};

/// How long the service may take to answer.
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("the machine's shared budget is not running")]
    NotRunning,
    #[error("this account may not use the machine's shared budget")]
    NotPermitted,
    #[error("the machine's shared budget cannot be used from here: {0}")]
    Unsupported(String),
    #[error("the reservation no longer exists")]
    LeaseLost,
    /// Room for more comes back by itself.
    #[error("{0}")]
    TooMany(String),
    #[error("the machine's shared budget refused: {0}")]
    Refused(String),
    #[error("lost the connection to the machine's shared budget: {0}")]
    Io(#[from] std::io::Error),
}

impl Error {
    /// Whether the service may be back in a moment, as when it restarts.
    pub fn is_temporary(&self) -> bool {
        matches!(self, Self::NotRunning | Self::Io(_))
    }

    /// Whether the same request can succeed later.
    pub fn may_pass(&self) -> bool {
        self.is_temporary() || matches!(self, Self::TooMany(_))
    }
}

impl From<Failure> for Error {
    fn from(f: Failure) -> Self {
        match f.code.as_str() {
            code::LEASE_LOST => Self::LeaseLost,
            code::UNSUPPORTED | code::INCOMPATIBLE => Self::Unsupported(f.message),
            code::TOO_MANY => Self::TooMany(f.message),
            _ => Self::Refused(f.message),
        }
    }
}

type Result<T> = std::result::Result<T, Error>;

pub struct Client {
    stream: UnixStream,
    buffer: Vec<u8>,
    next_id: u64,
    events: VecDeque<LeaseStatus>,
    /// When all requests must be answered, besides each having its own time.
    deadline: Option<Instant>,
    /// When the service last said anything.
    heard: Instant,
}

impl Client {
    /// Connect, and have this and all requests that follow end by `deadline`.
    pub fn connect(paths: &Paths, deadline: Instant) -> Result<Self> {
        let stream = connect_by(&paths.socket(), deadline).map_err(|e| match e.kind() {
            ErrorKind::NotFound | ErrorKind::ConnectionRefused => Error::NotRunning,
            ErrorKind::PermissionDenied => Error::NotPermitted,
            ErrorKind::WouldBlock => Error::Io(ErrorKind::TimedOut.into()),
            _ => Error::Io(e),
        })?;
        let mut client = Self {
            stream,
            buffer: Vec::new(),
            next_id: 0,
            events: VecDeque::new(),
            deadline: Some(deadline),
            heard: Instant::now(),
        };
        let _: Hello = client.request(&Self::greeting())?;
        Ok(client)
    }

    /// Keep the connection for longer than its deadline.
    pub fn stay(&mut self) {
        self.deadline = None;
    }

    /// Have all requests that follow end by `deadline`.
    pub fn finish_by(&mut self, deadline: Instant) {
        self.deadline = Some(deadline);
    }

    /// When the service last said anything.
    pub fn heard(&self) -> Instant {
        self.heard
    }

    /// Have the service say something, without waiting for it here.
    pub fn poke(&mut self) -> Result<()> {
        self.next_id += 1;
        let mut message = json!(Self::greeting());
        message["id"] = json!(self.next_id);
        let deadline = Instant::now() + Duration::from_millis(200);
        Ok(self.write(format!("{message}\n").as_bytes(), deadline)?)
    }

    fn greeting() -> Op {
        Op::Hello {
            protocol: PROTOCOL,
            pid: std::process::id(),
        }
    }

    /// Ask for `amount`, held by process `pid`, as lease `lease`. Asking
    /// again with the same ID finds the first request.
    pub fn reserve(
        &mut self,
        lease: &str,
        label: &str,
        amount: Amount,
        pid: u32,
    ) -> Result<LeaseStatus> {
        self.request(&Op::Reserve {
            lease: Some(lease.to_string()),
            label: label.to_string(),
            cpu: amount.cpu,
            memory: amount.memory,
            pid,
            start: start_of(pid),
        })
    }

    /// Pass `lease` to process `pid`, started at `start` if known.
    pub fn hand_over(&mut self, lease: &str, pid: u32, start: Option<u64>) -> Result<LeaseStatus> {
        self.request(&Op::Claim {
            lease: lease.to_string(),
            pid: Some(pid),
            start,
        })
    }

    pub fn release(&mut self, lease: &str) -> Result<()> {
        self.request::<Value>(&Op::Release {
            lease: lease.to_string(),
        })?;
        Ok(())
    }

    pub fn snapshot(&mut self) -> Result<Snapshot> {
        self.request(&Op::Snapshot)
    }

    /// Wait up to `timeout` for news of a lease followed here.
    pub fn next_event(&mut self, timeout: Duration) -> Result<Option<LeaseStatus>> {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(event) = self.events.pop_front() {
                return Ok(Some(event));
            }
            let Some(message) = self.read(deadline)? else {
                return Ok(None);
            };
            self.keep_event(message);
        }
    }

    fn keep_event(&mut self, message: Value) {
        // Kinds of events added by a newer service are passed over.
        if message.get("event").and_then(Value::as_str) == Some("lease")
            && let Ok(status) = serde_json::from_value(message)
        {
            self.events.push_back(status);
        }
    }

    fn request<T: DeserializeOwned>(&mut self, op: &Op) -> Result<T> {
        self.next_id += 1;
        let id = self.next_id;
        let mut message = json!(op);
        message["id"] = json!(id);
        let deadline = Instant::now() + REQUEST_TIMEOUT;
        let deadline = self.deadline.map_or(deadline, |d| d.min(deadline));
        if let Err(e) = self.write(format!("{message}\n").as_bytes(), deadline) {
            // The service may have said why it hung up.
            let last = self.read(deadline);
            return match last.ok().flatten().map(|mut m| m["error"].take()) {
                Some(error) => {
                    Err(serde_json::from_value::<Failure>(error).map_or(Error::Io(e), Error::from))
                }
                None => Err(e.into()),
            };
        }
        loop {
            let Some(mut message) = self.read(deadline)? else {
                return Err(Error::Io(ErrorKind::TimedOut.into()));
            };
            if message.get("event").is_some() {
                self.keep_event(message);
                continue;
            }
            // Without an ID it is about the connection as a whole.
            let answers = message.get("id").is_none_or(|v| v.is_null() || *v == id);
            if !answers {
                continue;
            }
            let invalid = |e: serde_json::Error| Error::Io(e.into());
            return match message.get_mut("error").map(Value::take) {
                Some(error) => Err(serde_json::from_value::<Failure>(error)
                    .map_err(invalid)?
                    .into()),
                None => serde_json::from_value(message["ok"].take()).map_err(invalid),
            };
        }
    }

    /// Like `write_all`, with one deadline for all of it.
    fn write(&mut self, mut bytes: &[u8], deadline: Instant) -> std::io::Result<()> {
        while !bytes.is_empty() {
            if Instant::now() >= deadline {
                return Err(ErrorKind::TimedOut.into());
            }
            self.stream.set_write_timeout(Some(time_until(deadline)))?;
            match self.stream.write(bytes) {
                Ok(0) => return Err(ErrorKind::WriteZero.into()),
                Ok(n) => bytes = &bytes[n..],
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    /// The next message, or `None` once `deadline` has passed.
    fn read(&mut self, deadline: Instant) -> Result<Option<Value>> {
        loop {
            if let Some(end) = self.buffer.iter().position(|b| *b == b'\n') {
                let line: Vec<u8> = self.buffer.drain(..=end).collect();
                self.heard = Instant::now();
                let message = serde_json::from_slice(&line).map_err(std::io::Error::from)?;
                return Ok(Some(message));
            }
            // A snapshot can be longer than a request.
            if self.buffer.len() > 256 * MAX_LINE {
                return Err(Error::Io(ErrorKind::InvalidData.into()));
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Ok(None);
            }
            self.stream.set_read_timeout(Some(left))?;
            let mut chunk = [0; 4096];
            match self.stream.read(&mut chunk) {
                Ok(0) => return Err(Error::Io(ErrorKind::UnexpectedEof.into())),
                Ok(n) => self.buffer.extend_from_slice(&chunk[..n]),
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) => return Err(e.into()),
            }
        }
    }
}

/// What is left until `deadline`, as a timeout, which must not be zero.
fn time_until(deadline: Instant) -> Duration {
    deadline
        .saturating_duration_since(Instant::now())
        .max(Duration::from_millis(1))
}

/// Connect to `path`. Unlike with `UnixStream::connect`, a service that hangs
/// and no longer accepts connections cannot make this wait forever.
fn connect_by(path: &Path, deadline: Instant) -> std::io::Result<UnixStream> {
    let socket = socket2::Socket::new(socket2::Domain::UNIX, socket2::Type::STREAM, None)?;
    // Linux applies this to connecting as well. macOS never waits there.
    socket.set_write_timeout(Some(time_until(deadline)))?;
    socket.connect(&socket2::SockAddr::unix(path)?)?;
    Ok(std::os::fd::OwnedFd::from(socket).into())
}

/// When process `pid` started, if it can be told.
pub fn start_of(pid: u32) -> Option<u64> {
    process::lookup(pid).ok().flatten().map(|p| p.start)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::fd::AsRawFd;

    #[test]
    fn a_service_that_accepts_nothing_cannot_hold_up_a_client() {
        let dir = tempfile::tempdir_in("/tmp").unwrap();
        let paths = Paths {
            config: dir.path().join("budget.toml"),
            dir: dir.path().to_path_buf(),
        };
        let listener = std::os::unix::net::UnixListener::bind(paths.socket()).unwrap();
        // SAFETY: only makes the queue of an open socket short. Not 0, which
        // macOS takes for the longest.
        assert_eq!(unsafe { libc::listen(listener.as_raw_fd(), 1) }, 0);
        let start = Instant::now();
        let soon = || Instant::now() + Duration::from_millis(100);
        // The queue takes a few, which then get no answer.
        let waiting: Vec<_> = (0..5)
            .map_while(|_| connect_by(&paths.socket(), soon()).ok())
            .collect();
        assert!(waiting.len() < 5);
        assert!(Client::connect(&paths, soon()).is_err());
        assert!(start.elapsed() < Duration::from_secs(3));
    }

    #[test]
    fn a_service_that_reads_nothing_cannot_hold_up_a_client() {
        let (stream, _service) = UnixStream::pair().unwrap();
        let mut client = Client {
            stream,
            buffer: Vec::new(),
            next_id: 0,
            events: VecDeque::new(),
            deadline: None,
            heard: Instant::now(),
        };
        let start = Instant::now();
        // More than the socket takes without anyone reading it.
        let long = vec![b'x'; 16 << 20];
        let result = client.write(&long, start + Duration::from_millis(200));
        assert_eq!(result.unwrap_err().kind(), ErrorKind::TimedOut);
        assert!(start.elapsed() < Duration::from_secs(2));
    }
}
