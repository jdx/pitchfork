//! How `pitchfork exec` and daemons take part in the machine's budget.

use crate::budget::client::{Client, Error};
use crate::budget::config::Paths;
use crate::budget::protocol::{Amount, LeaseStatus, Snapshot, State};
use std::time::{Duration, Instant};

/// How long to wait for a service that is not there, as while it restarts,
/// before going on without it.
const PATIENCE: Duration = Duration::from_secs(5);

/// How often a wait looks at whether it was called off.
const LOOK: Duration = Duration::from_millis(200);

/// A share of the machine's budget. It ends with the process that holds it,
/// so keeping this needs no connection, and the service may restart.
#[derive(Debug)]
pub struct MachineLease {
    paths: Paths,
    id: String,
    amount: Amount,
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
/// Blocks. `waiting` hears where the request stands whenever that changes.
pub fn acquire(
    label: &str,
    amount: Amount,
    pid: u32,
    cancelled: impl Fn() -> bool,
    mut waiting: impl FnMut(&LeaseStatus),
) -> Joined {
    let paths = Paths::locate();
    // The request made so far, to be found again after a lost connection.
    let mut lease: Option<String> = None;
    let mut away_since: Option<Instant> = None;
    loop {
        let error = match attempt(
            &paths,
            label,
            amount,
            pid,
            &mut lease,
            &cancelled,
            &mut |status| {
                away_since = None;
                waiting(status);
            },
        ) {
            Ok(Some(amount)) => {
                return Joined::Granted(MachineLease {
                    paths,
                    id: lease.expect("granted by its ID"),
                    amount,
                });
            }
            Ok(None) => return Joined::Cancelled,
            Err(Error::LeaseLost) => {
                // The service forgot it: ask again, from the back.
                lease = None;
                continue;
            }
            Err(e) => e,
        };
        let since = *away_since.get_or_insert_with(Instant::now);
        if !error.is_temporary() || since.elapsed() >= PATIENCE {
            return Joined::Without(error);
        }
        if cancelled() {
            // Forgotten by the service once nobody comes back for it, or
            // when `pid` ends.
            return Joined::Cancelled;
        }
        std::thread::sleep(LOOK);
    }
}

/// Wait on one connection. Returns the amount granted, or `None` if the wait
/// was called off.
fn attempt(
    paths: &Paths,
    label: &str,
    amount: Amount,
    pid: u32,
    lease: &mut Option<String>,
    cancelled: &impl Fn() -> bool,
    waiting: &mut impl FnMut(&LeaseStatus),
) -> Result<Option<Amount>, Error> {
    let mut client = Client::connect(paths)?;
    let mut status = match lease {
        Some(id) => client.claim(id, None)?,
        None => client.reserve(label, amount, pid)?,
    };
    *lease = Some(status.lease.clone());
    loop {
        match status.state {
            State::Granted => return Ok(Some(status.amount)),
            State::Gone => return Err(Error::LeaseLost),
            State::Waiting => waiting(&status),
        }
        status = loop {
            if cancelled() {
                client.release(&status.lease)?;
                return Ok(None);
            }
            if let Some(news) = client.next_event(LOOK)? {
                break news;
            }
        };
    }
}

impl MachineLease {
    /// What was granted, possibly less than was asked for.
    pub fn amount(&self) -> Amount {
        self.amount
    }

    /// Pass this share to process `pid`, whose end then ends it. Blocks for
    /// a moment.
    pub fn hand_over(&self, pid: u32) -> Result<(), Error> {
        Client::connect(&self.paths)?.claim(&self.id, Some(pid))?;
        Ok(())
    }

    /// Give this share back. Blocks for a moment. If the service cannot be
    /// reached, the share ends with its holder.
    pub fn release(&self) {
        let released = Client::connect(&self.paths).and_then(|mut c| c.release(&self.id));
        if let Err(e) = released {
            debug!("failed to release a share of the machine's budget: {e}");
        }
    }
}

/// The machine's budget and who uses it. `None` where there is none.
pub fn snapshot() -> Option<Result<Snapshot, Error>> {
    let paths = Paths::locate();
    paths
        .installed()
        .then(|| Client::connect(&paths)?.snapshot())
}
