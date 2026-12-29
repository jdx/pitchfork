//! How `pitchfork exec` and daemons take part in the machine's budget.

use crate::budget::client::{self, Client, Error, REQUEST_TIMEOUT};
use crate::budget::config::Paths;
use crate::budget::protocol::{Amount, LeaseStatus, Snapshot, State};
use std::time::{Duration, Instant};

/// How long to wait for a service that is not there, as while it restarts,
/// before going on without it.
const PATIENCE: Duration = Duration::from_secs(5);

/// How often a waiting client makes sure that the service still answers. It
/// can be long before there is news, and a service that hangs has none.
const CHECK_INTERVAL: Duration = Duration::from_secs(2);

/// How often a wait looks at whether it was called off.
const LOOK: Duration = Duration::from_millis(200);

/// How often to try again when the account has too many requests.
const FULL_PAUSE: Duration = Duration::from_secs(1);

/// The longest pause between attempts at what has to be done in the end.
const LONGEST_PAUSE: Duration = Duration::from_secs(5);

/// A share of the machine's budget. It ends with the process that holds it,
/// so keeping this needs no connection, and the service may restart.
#[derive(Debug, Clone)]
pub struct MachineLease {
    paths: Paths,
    id: String,
    amount: Amount,
}

/// What a request waits for.
pub enum Waiting<'a> {
    /// In line for its share.
    InLine(&'a LeaseStatus),
    /// To get in line: the account has too many requests, as this says.
    Full(&'a Error),
}

/// How asking for a share ended.
#[derive(Debug)]
pub enum Joined {
    Granted(MachineLease),
    /// `cancelled` said to stop. Nothing is reserved.
    Cancelled,
    /// The work goes ahead without a share.
    Without(Error),
}

/// Whether this machine has a shared budget.
pub fn installed() -> bool {
    Paths::locate().installed()
}

/// Ask for `amount`, held by process `pid`, and wait until it is granted.
/// Blocks. `waiting` hears what the request waits for whenever that changes.
pub fn acquire(
    label: &str,
    amount: Amount,
    pid: u32,
    cancelled: impl Fn() -> bool,
    mut waiting: impl FnMut(Waiting),
) -> Joined {
    // The ID is chosen here, so that the request can be found again and ended
    // even if the service took it and its answer was lost.
    let lease = MachineLease {
        paths: Paths::locate(),
        id: uuid::Uuid::new_v4().simple().to_string(),
        amount,
    };
    let mut asked = false;
    let mut heard = Instant::now();
    let mut full = false;
    let outcome = loop {
        let error = match lease.attempt(
            label,
            pid,
            &mut heard,
            &mut asked,
            &cancelled,
            &mut |status| {
                full = false;
                waiting(Waiting::InLine(status));
            },
        ) {
            Ok(Some(amount)) => return Joined::Granted(MachineLease { amount, ..lease }),
            Ok(None) => return Joined::Cancelled,
            // The service forgot it: ask again, from the back.
            Err(Error::LeaseLost) => {
                heard = Instant::now();
                continue;
            }
            Err(e) => e,
        };
        if cancelled() {
            break Joined::Cancelled;
        }
        if matches!(error, Error::TooMany(_)) {
            // The budget is there, so this is no reason to go without.
            heard = Instant::now();
            if !std::mem::replace(&mut full, true) {
                waiting(Waiting::Full(&error));
            }
            pause(FULL_PAUSE, &cancelled);
            continue;
        }
        if !error.is_temporary() || heard.elapsed() >= PATIENCE {
            break Joined::Without(error);
        }
        std::thread::sleep(LOOK);
    };
    if asked {
        lease.release_in_background();
    }
    outcome
}

/// Sleep for `time`, or less if `cancelled`.
fn pause(time: Duration, cancelled: &impl Fn() -> bool) {
    let end = Instant::now() + time;
    while Instant::now() < end && !cancelled() {
        std::thread::sleep(LOOK);
    }
}

impl MachineLease {
    /// What was granted, possibly less than was asked for.
    pub fn amount(&self) -> Amount {
        self.amount
    }

    /// Ask for this lease and wait on one connection. Returns the amount
    /// granted, or `None` if the wait was called off and the request ended.
    /// `heard` is when the service was last known to be there, and it fails
    /// once that is [`PATIENCE`] ago.
    fn attempt(
        &self,
        label: &str,
        pid: u32,
        heard: &mut Instant,
        asked: &mut bool,
        cancelled: &impl Fn() -> bool,
        waiting: &mut impl FnMut(&LeaseStatus),
    ) -> Result<Option<Amount>, Error> {
        let mut client = Client::connect(&self.paths, *heard + PATIENCE)?;
        *asked = true;
        // `heard` stays if this fails, though the service has greeted: one
        // that greets and never answers this would be waited for forever.
        let mut status = client.reserve(&self.id, label, self.amount, pid)?;
        client.stay();
        let mut poked = *heard;
        loop {
            *heard = client.heard();
            match status.state {
                State::Granted => return Ok(Some(status.amount)),
                State::Gone => return Err(Error::LeaseLost),
                State::Waiting => waiting(&status),
            }
            status = loop {
                if cancelled() {
                    // If that takes longer, it is done in the background.
                    client.finish_by(Instant::now() + 2 * LOOK);
                    client.release(&self.id)?;
                    return Ok(None);
                }
                match client.next_event(LOOK) {
                    Ok(Some(news)) => break news,
                    Ok(None) => {}
                    Err(e) => {
                        // It went away just now, not when it last had
                        // something to say. A restart gets the whole time.
                        *heard = Instant::now();
                        return Err(e);
                    }
                }
                *heard = client.heard();
                if heard.elapsed() >= PATIENCE {
                    return Err(Error::Io(std::io::ErrorKind::TimedOut.into()));
                }
                // Once for each time it was heard, and then it is its turn.
                if heard.elapsed() >= CHECK_INTERVAL && poked <= *heard {
                    poked = Instant::now();
                    client.poke()?;
                }
            };
        }
    }

    /// Pass this share to process `pid`, whose end then ends it. Does not
    /// block: it takes a moment, or until the service is back.
    pub fn hand_over(&self, pid: u32) {
        // Read now: later the ID may belong to another process.
        let start = client::start_of(pid);
        self.persist(
            move |client, id| client.hand_over(id, pid, start).map(drop),
            // Often the process has ended by then.
            move |e| debug!("failed to pass a share of the machine's budget to pid {pid}: {e}"),
        );
    }

    fn connect(&self) -> Result<Client, Error> {
        Client::connect(&self.paths, Instant::now() + REQUEST_TIMEOUT)
    }

    /// Give this share back. Blocks for a moment. If the service cannot be
    /// reached, the share ends with its holder.
    pub fn release(&self) {
        let released = self.connect().and_then(|mut c| c.release(&self.id));
        if let Err(e) = released {
            debug!("failed to release a share of the machine's budget: {e}");
        }
    }

    /// Give this share back, or withdraw the request for it, once the service
    /// can be reached. For a holder that lives on, which would keep it.
    pub fn release_in_background(&self) {
        self.persist(|client, id| client.release(id), |e| {
            // It is kept for as long as its holder runs.
            warn!("a share of the machine's budget that is no longer needed could not be given back: {e}");
        });
    }

    /// Do `what` on a thread, again and again until the service answers.
    /// `refused` hears why if it never will.
    fn persist(
        &self,
        what: impl Fn(&mut Client, &str) -> Result<(), Error> + Send + 'static,
        refused: impl Fn(Error) + Send + 'static,
    ) {
        let lease = self.clone();
        std::thread::spawn(move || {
            let mut wait = LOOK;
            loop {
                match lease.connect().and_then(|mut c| what(&mut c, &lease.id)) {
                    // Ended meanwhile, which settles it as well.
                    Ok(()) | Err(Error::LeaseLost) => return,
                    // Removed, and all shares with it.
                    Err(_) if !lease.paths.installed() => return,
                    Err(e) if !e.may_pass() => return refused(e),
                    Err(_) => std::thread::sleep(wait),
                }
                wait = (wait * 2).min(LONGEST_PAUSE);
            }
        });
    }
}

/// The machine's budget and who uses it. `None` where there is none.
pub fn snapshot() -> Option<Result<Snapshot, Error>> {
    let paths = Paths::locate();
    paths
        .installed()
        .then(|| Client::connect(&paths, Instant::now() + REQUEST_TIMEOUT)?.snapshot())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    use std::io::{BufRead, BufReader, Write};

    /// The command runs already, so its share must reach it even if the
    /// service is away at that moment.
    #[test]
    fn a_share_is_handed_over_once_the_service_is_back() {
        let dir = tempfile::tempdir_in("/tmp").unwrap();
        let paths = Paths {
            config: dir.path().join("budget.toml"),
            dir: dir.path().to_path_buf(),
        };
        std::fs::write(&paths.config, "cpu = 1").unwrap();
        let lease = MachineLease {
            paths: paths.clone(),
            id: "a".into(),
            amount: Amount::default(),
        };
        let me = std::process::id();
        lease.hand_over(me);
        std::thread::sleep(LOOK);
        let service = std::os::unix::net::UnixListener::bind(paths.socket()).unwrap();
        let (mut stream, _) = service.accept().unwrap();
        let mut lines = BufReader::new(stream.try_clone().unwrap()).lines();
        let mut next =
            || -> Value { serde_json::from_str(&lines.next().unwrap().unwrap()).unwrap() };
        let hello = next();
        let answer = json!({"protocol": 1, "version": "1", "features": []});
        writeln!(stream, "{}", json!({"id": hello["id"], "ok": answer})).unwrap();
        let claim = next();
        assert_eq!(
            (&claim["op"], &claim["lease"]),
            (&json!("claim"), &json!("a"))
        );
        assert_eq!(claim["pid"], me);
        assert_eq!(claim["start"], json!(client::start_of(me).unwrap()));
    }
}
