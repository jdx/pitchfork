//! One connection to the budget service. The socket never blocks: whatever
//! waits for it does so in `ready`, with a deadline.

use crate::client::after;
use crate::types::Server;
use crate::wire::{Failure, Hello, Op, PROTOCOL, Status};
use crate::{Error, Result};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use socket2::{Domain, SockAddr, Socket, Type};
use std::io::{ErrorKind, Read};
use std::os::fd::{AsFd, AsRawFd, BorrowedFd};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// How long the service can say nothing before it is asked whether it is still
/// there. A lease can wait for hours without news.
const CHECK_AFTER: Duration = Duration::from_secs(2);

/// How often the socket is read for what has already arrived, so that a service
/// that never stops sending does not hold up its caller. Together that is more
/// than a socket usually holds.
const MAX_READS: usize = 64;

/// The longest message accepted. A snapshot has an entry for each lease.
const MAX_MESSAGE: usize = 16 << 20;

#[derive(Debug)]
pub struct Connection {
    socket: Socket,
    buffer: Vec<u8>,
    /// How much of `buffer` is known to have no end of a message.
    searched: usize,
    next_id: u64,
    server: Server,
    /// News that arrived while waiting for an answer.
    news: Vec<Status>,
    /// When the service last said anything.
    heard: Instant,
    /// When it was last asked whether it is there.
    asked: Option<Instant>,
}

/// Where the machine's service listens, or the one in `PITCHFORK_BUDGET_DIR`,
/// as for pitchfork itself.
pub fn default_socket() -> PathBuf {
    let dir = std::env::var_os("PITCHFORK_BUDGET_DIR").filter(|dir| !dir.is_empty());
    let dir = dir.map_or_else(
        || {
            PathBuf::from(if cfg!(target_os = "macos") {
                "/var/run/pitchfork"
            } else {
                "/run/pitchfork"
            })
        },
        PathBuf::from,
    );
    dir.join("budget.sock")
}

impl Connection {
    /// Connect to the service at `path` and learn what it is.
    pub fn open(path: &Path, deadline: Instant) -> Result<Self> {
        let mut connection = Self {
            socket: connect(path, deadline)?,
            buffer: Vec::new(),
            searched: 0,
            next_id: 0,
            server: Server {
                scope: Default::default(),
                version: String::new(),
                features: Vec::new(),
            },
            news: Vec::new(),
            heard: Instant::now(),
            asked: None,
        };
        let id = connection.send(&greeting(), deadline)?;
        let hello: Hello = connection.answer(id, deadline)?;
        if hello.protocol != PROTOCOL {
            return Err(Error::Incompatible(format!(
                "it speaks version {} of the protocol, and this program version {PROTOCOL}",
                hello.protocol
            )));
        }
        connection.server = Server {
            scope: hello.scope,
            version: hello.version,
            features: hello.features,
        };
        Ok(connection)
    }

    pub fn server(&self) -> &Server {
        &self.server
    }

    /// Ask for something and wait for the answer. An operation that the
    /// service lacks is not sent.
    pub fn request<T: DeserializeOwned>(&mut self, op: &Op, deadline: Instant) -> Result<T> {
        if let Some(feature) = op.feature().filter(|f| !self.server.supports(f)) {
            return Err(Error::Unsupported(format!(
                "pitchfork {} cannot do {feature:?}",
                self.server.version
            )));
        }
        let id = self.send(op, deadline)?;
        self.answer(id, deadline)
    }

    /// What the service has said about leases since the last time. Does not
    /// wait. Fails once the service hung up and all it said was returned.
    pub fn news(&mut self) -> Result<Vec<Status>> {
        match self.take_in() {
            Err(e) if self.news.is_empty() => Err(e),
            _ => Ok(std::mem::take(&mut self.news)),
        }
    }

    /// Leaves no whole message in the buffer: nothing would say that it is
    /// there, as the socket does for what was not read.
    fn take_in(&mut self) -> Result<()> {
        for reads in 0.. {
            // Answers to `check` come without news.
            while let Some(message) = self.buffered()? {
                self.keep_news(message);
            }
            if reads == MAX_READS || !self.read()? {
                break;
            }
        }
        Ok(())
    }

    /// Make sure now and then that the service is still there, without waiting
    /// for its answer. Fails if none came within `timeout`, and otherwise
    /// returns how long it is until this has to be called again.
    pub fn check(&mut self, timeout: Duration) -> Result<Duration> {
        if let Some(asked) = self.asked.filter(|asked| *asked > self.heard) {
            let left = timeout.saturating_sub(asked.elapsed());
            return if left.is_zero() {
                Err(Error::TimedOut)
            } else {
                Ok(left)
            };
        }
        let left = CHECK_AFTER.saturating_sub(self.heard.elapsed());
        if !left.is_zero() {
            return Ok(left);
        }
        self.send(&greeting(), after(timeout))?;
        self.asked = Some(Instant::now());
        Ok(timeout)
    }

    /// Wait until the service says something, for `time` at most.
    pub fn sleep(&self, time: Duration) -> Result<()> {
        ready(&self.socket, libc::POLLIN, after(time)).map(drop)
    }

    /// Returns the ID of the request.
    fn send(&mut self, op: &Op, deadline: Instant) -> Result<u64> {
        self.next_id += 1;
        let mut message = json!(op);
        message["id"] = json!(self.next_id);
        let line = format!("{message}\n");
        let mut rest = line.as_bytes();
        // Without a signal if the service hung up, which would end a program
        // that does not ignore it. On macOS, socket2 sets that on the socket.
        #[cfg(any(target_os = "linux", target_os = "android"))]
        let flags = libc::MSG_NOSIGNAL;
        #[cfg(not(any(target_os = "linux", target_os = "android")))]
        let flags = 0;
        while !rest.is_empty() {
            match self.socket.send_with_flags(rest, flags) {
                Ok(n) => rest = &rest[n..],
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) if e.kind() == ErrorKind::WouldBlock => {
                    if !ready(&self.socket, libc::POLLOUT, deadline)? {
                        return Err(Error::TimedOut);
                    }
                }
                // It may have said why, and otherwise reading says this again.
                Err(e) if hung_up(&e) => break,
                Err(e) => return Err(Error::Io(e)),
            }
        }
        Ok(self.next_id)
    }

    /// The answer to request `id`.
    fn answer<T: DeserializeOwned>(&mut self, id: u64, deadline: Instant) -> Result<T> {
        let mut late_reads = 0;
        loop {
            while let Some(mut message) = self.buffered()? {
                // Without an ID it is about the connection as a whole.
                let ours = message.get("id").is_none_or(|v| v.is_null() || *v == id);
                if message.get("event").is_some() || !ours {
                    self.keep_news(message);
                    continue;
                }
                if let Some(failure) = message.get_mut("error").map(Value::take) {
                    let failure: Failure = serde_json::from_value(failure).map_err(garbled)?;
                    return Err(failure.into());
                }
                return serde_json::from_value(message["ok"].take()).map_err(garbled);
            }
            // What arrived in time is still read when it is late, as after this
            // process was held up. More may keep coming, so not without end.
            if Instant::now() >= deadline {
                if late_reads == MAX_READS {
                    return Err(Error::TimedOut);
                }
                late_reads += 1;
            }
            if !self.read()? && !ready(&self.socket, libc::POLLIN, deadline)? {
                return Err(Error::TimedOut);
            }
        }
    }

    fn keep_news(&mut self, message: Value) {
        // Other events are from a newer service.
        if message.get("event").and_then(Value::as_str) == Some("lease")
            && let Ok(status) = serde_json::from_value(message)
        {
            self.news.push(status);
        }
    }

    /// The next message that was read already, if there is a whole one.
    fn buffered(&mut self) -> Result<Option<Value>> {
        let end = self.buffer[self.searched..]
            .iter()
            .position(|b| *b == b'\n');
        let Some(end) = end else {
            self.searched = self.buffer.len();
            if self.searched > MAX_MESSAGE {
                return Err(Error::Incompatible("its answer does not end".into()));
            }
            return Ok(None);
        };
        let line: Vec<u8> = self.buffer.drain(..=self.searched + end).collect();
        self.searched = 0;
        self.heard = Instant::now();
        let message: Value = serde_json::from_slice(&line).map_err(garbled)?;
        if message.is_object() {
            Ok(Some(message))
        } else {
            Err(Error::Incompatible("it sent something else".into()))
        }
    }

    /// Read once from the socket into the buffer, and say whether there was
    /// anything. Does not wait.
    fn read(&mut self) -> Result<bool> {
        let mut chunk = [0; 4096];
        loop {
            return match (&self.socket).read(&mut chunk) {
                Ok(0) => Err(Error::Disconnected),
                Ok(n) => {
                    self.buffer.extend_from_slice(&chunk[..n]);
                    Ok(true)
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => Ok(false),
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(e) if hung_up(&e) => Err(Error::Disconnected),
                Err(e) => Err(Error::Io(e)),
            };
        }
    }
}

impl AsFd for Connection {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.socket.as_fd()
    }
}

fn greeting() -> Op<'static> {
    Op::Hello {
        protocol: PROTOCOL,
        pid: std::process::id(),
    }
}

fn connect(path: &Path, deadline: Instant) -> Result<Socket> {
    let address = SockAddr::unix(path).map_err(Error::Io)?;
    let socket = loop {
        // Another one after a signal: what state that leaves it in is not
        // defined, and the time that is left has to be set again.
        let socket = Socket::new(Domain::UNIX, Type::STREAM, None).map_err(Error::Io)?;
        // Linux applies this to connecting as well, which waits while the
        // service accepts nothing. macOS never waits there. Not zero, which is
        // forever.
        let left = deadline.saturating_duration_since(Instant::now());
        socket
            .set_write_timeout(Some(left.max(Duration::from_millis(1))))
            .map_err(Error::Io)?;
        match socket.connect(&address) {
            Ok(()) => break socket,
            Err(e) => match e.kind() {
                ErrorKind::Interrupted if Instant::now() < deadline => {}
                ErrorKind::Interrupted => return Err(Error::TimedOut),
                ErrorKind::NotFound | ErrorKind::ConnectionRefused => {
                    return Err(Error::NotRunning);
                }
                ErrorKind::PermissionDenied => return Err(Error::NotPermitted),
                ErrorKind::WouldBlock | ErrorKind::TimedOut => return Err(Error::TimedOut),
                _ => return Err(Error::Io(e)),
            },
        }
    };
    socket.set_nonblocking(true).map_err(Error::Io)?;
    Ok(socket)
}

/// Wait until `socket` can be read from or written to, and say whether it can.
fn ready(socket: &Socket, events: libc::c_short, deadline: Instant) -> Result<bool> {
    let mut poll = libc::pollfd {
        fd: socket.as_raw_fd(),
        events,
        revents: 0,
    };
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        // Rounded up, so that it does not spin through the last millisecond.
        let millis = left.as_nanos().div_ceil(1_000_000);
        let millis = libc::c_int::try_from(millis).unwrap_or(libc::c_int::MAX);
        // SAFETY: `poll` is one valid entry, and its descriptor is open.
        match unsafe { libc::poll(&mut poll, 1, millis) } {
            0 if Instant::now() >= deadline => return Ok(false),
            0 => {}
            n if n > 0 => return Ok(true),
            _ => {
                let e = std::io::Error::last_os_error();
                if e.kind() != ErrorKind::Interrupted {
                    return Err(Error::Io(e));
                }
            }
        }
    }
}

fn hung_up(e: &std::io::Error) -> bool {
    use ErrorKind::*;
    matches!(e.kind(), BrokenPipe | ConnectionReset | NotConnected)
}

fn garbled(e: serde_json::Error) -> Error {
    Error::Incompatible(format!("cannot understand its answer: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::os::unix::net::UnixStream;

    /// A connection and the service's end of it.
    fn pair() -> (Connection, UnixStream) {
        let (socket, service) = UnixStream::pair().unwrap();
        socket.set_nonblocking(true).unwrap();
        let connection = Connection {
            socket: std::os::fd::OwnedFd::from(socket).into(),
            buffer: Vec::new(),
            searched: 0,
            next_id: 0,
            server: Server {
                scope: Default::default(),
                version: String::new(),
                features: Vec::new(),
            },
            news: Vec::new(),
            heard: Instant::now(),
            asked: None,
        };
        (connection, service)
    }

    /// The socket does not say that there is something in the buffer, so news
    /// left there would not be noticed.
    #[test]
    fn no_news_stays_in_the_buffer() {
        let (mut connection, mut service) = pair();
        let mut said = "{\"event\":\"other\"}\n".repeat(5000);
        said += "{\"event\":\"lease\",\"lease\":\"a\",\"state\":\"granted\"}\n";
        connection.buffer = said.into_bytes();
        assert_eq!(connection.news().unwrap().len(), 1);

        // More than is read at once: the rest is still in the socket.
        let writer = std::thread::spawn(move || {
            let line = "{\"event\":\"lease\",\"lease\":\"a\",\"state\":\"waiting\"}\n";
            for _ in 0..20_000 {
                service.write_all(line.as_bytes()).unwrap();
            }
            service
        });
        let mut news = 0;
        while news < 20_000 {
            assert!(
                ready(
                    &connection.socket,
                    libc::POLLIN,
                    after(Duration::from_secs(10))
                )
                .unwrap()
            );
            news += connection.news().unwrap().len();
            assert!(!connection.buffer.contains(&b'\n'));
        }
        assert_eq!(news, 20_000);
        drop(writer.join().unwrap());
        assert!(matches!(connection.news(), Err(Error::Disconnected)));
    }

    /// An answer that was there in time counts, however long it is.
    #[test]
    fn an_answer_that_takes_several_reads_is_found_at_the_deadline() {
        let (mut connection, mut service) = pair();
        // As much as fits into a socket everywhere.
        let long = "x".repeat(6000);
        writeln!(service, "{{\"id\":1,\"ok\":\"{long}\"}}").unwrap();
        let answer: String = connection.answer(1, Instant::now()).unwrap();
        assert_eq!(answer, long);
    }

    /// And whatever is before it.
    #[test]
    fn an_answer_behind_other_messages_is_found_at_the_deadline() {
        let said = b"{\"event\":\"other\"}\n{\"id\":1,\"ok\":1}\n{\"id\":2,\"ok\":7}\n";
        for read_already in [true, false] {
            let (mut connection, mut service) = pair();
            if read_already {
                connection.buffer = said.to_vec();
            } else {
                service.write_all(said).unwrap();
            }
            assert_eq!(connection.answer::<u8>(2, Instant::now()).unwrap(), 7);
            assert!(matches!(
                connection.answer::<u8>(3, Instant::now()),
                Err(Error::TimedOut)
            ));
        }
    }
}
