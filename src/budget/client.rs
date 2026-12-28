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
use std::time::{Duration, Instant};

/// How long the service may take to answer.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);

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
}

impl Client {
    pub fn connect(paths: &Paths) -> Result<Self> {
        let stream = UnixStream::connect(paths.socket()).map_err(|e| match e.kind() {
            ErrorKind::NotFound | ErrorKind::ConnectionRefused => Error::NotRunning,
            ErrorKind::PermissionDenied => Error::NotPermitted,
            _ => Error::Io(e),
        })?;
        stream.set_write_timeout(Some(REQUEST_TIMEOUT))?;
        let mut client = Self {
            stream,
            buffer: Vec::new(),
            next_id: 0,
            events: VecDeque::new(),
        };
        let _: Hello = client.request(&Op::Hello {
            protocol: PROTOCOL,
            pid: std::process::id(),
        })?;
        Ok(client)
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
        if let Err(e) = self.stream.write_all(format!("{message}\n").as_bytes()) {
            // The service may have said why it hung up.
            let last = self.read(Instant::now() + REQUEST_TIMEOUT);
            return match last.ok().flatten().map(|mut m| m["error"].take()) {
                Some(error) => {
                    Err(serde_json::from_value::<Failure>(error).map_or(Error::Io(e), Error::from))
                }
                None => Err(e.into()),
            };
        }
        let deadline = Instant::now() + REQUEST_TIMEOUT;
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

    /// The next message, or `None` once `deadline` has passed.
    fn read(&mut self, deadline: Instant) -> Result<Option<Value>> {
        loop {
            if let Some(end) = self.buffer.iter().position(|b| *b == b'\n') {
                let line: Vec<u8> = self.buffer.drain(..=end).collect();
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

/// When process `pid` started, if it can be told.
pub fn start_of(pid: u32) -> Option<u64> {
    process::lookup(pid).ok().flatten().map(|p| p.start)
}
