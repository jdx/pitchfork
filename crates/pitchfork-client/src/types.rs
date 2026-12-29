use crate::{Error, Result};
use serde::Deserialize;
use std::fmt;
use std::str::FromStr;

/// As much of a label as the service keeps, in bytes.
const MAX_LABEL: usize = 256;

/// An amount of CPU and memory.
#[derive(Debug, Clone, Copy, Default, PartialEq, Deserialize)]
#[non_exhaustive]
pub struct Amount {
    /// In cores. A share of one is fine, such as 0.5.
    #[serde(default)]
    pub cpu: f64,
    /// In bytes.
    #[serde(default)]
    pub memory: u64,
}

impl Amount {
    /// `cpu` cores and `memory` bytes. Either can be 0, not both.
    pub fn new(cpu: f64, memory: u64) -> Self {
        Self { cpu, memory }
    }
}

/// A budget, or the most an account may hold. `None` is not limited.
#[derive(Debug, Clone, Copy, Default, PartialEq, Deserialize)]
#[non_exhaustive]
pub struct Limit {
    /// In cores.
    #[serde(default)]
    pub cpu: Option<f64>,
    /// In bytes.
    #[serde(default)]
    pub memory: Option<u64>,
}

/// Names a lease: 32 random hexadecimal digits. Only the account it belongs to
/// can do anything with it.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Deserialize)]
#[serde(transparent)]
pub struct LeaseId(String);

impl LeaseId {
    fn random() -> Self {
        let mut bytes = [0; 16];
        getrandom::fill(&mut bytes).expect("the system has random numbers");
        Self(bytes.iter().map(|b| format!("{b:02x}")).collect())
    }

    /// The ID as text, which can be parsed back.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for LeaseId {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for LeaseId {
    type Err = Error;

    fn from_str(text: &str) -> Result<Self> {
        let digit = |b| matches!(b, b'0'..=b'9' | b'a'..=b'f');
        if text.len() == 32 && text.bytes().all(digit) {
            Ok(Self(text.to_string()))
        } else {
            Err(Error::InvalidRequest(format!("{text:?} is not a lease ID")))
        }
    }
}

/// The process that a lease belongs to and ends with. Remembers when that
/// process started, so that another one with the same process ID later is not
/// taken for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Holder {
    pub(crate) pid: u32,
    pub(crate) start: Option<u64>,
}

impl Holder {
    /// This process.
    pub fn current() -> Self {
        let pid = std::process::id();
        Self::process(pid).unwrap_or(Self { pid, start: None })
    }

    /// The process that has the ID `pid` now. It must be one of this account.
    pub fn process(pid: u32) -> Result<Self> {
        #[cfg(unix)]
        let start = crate::process::start_of(pid)?;
        #[cfg(not(unix))]
        let start = None;
        Ok(Self { pid, start })
    }

    /// Its process ID.
    pub fn pid(&self) -> u32 {
        self.pid
    }
}

/// What to reserve. It carries the ID of the lease, so making the same request
/// again finds the first one instead of reserving twice.
#[derive(Debug, Clone)]
pub struct Request {
    pub(crate) id: LeaseId,
    pub(crate) label: String,
    pub(crate) amount: Amount,
    pub(crate) holder: Holder,
}

impl Request {
    /// Ask for `amount`, held by this process. `label` says what it is for, to
    /// this account and root only. Of a long one the first 256 bytes are kept.
    ///
    /// # Panics
    ///
    /// If the system cannot provide random numbers.
    pub fn new(label: impl Into<String>, amount: Amount) -> Self {
        let mut label = label.into();
        // The service hangs up on a message that is too long.
        label.truncate(label.floor_char_boundary(MAX_LABEL));
        Self {
            id: LeaseId::random(),
            label,
            amount,
            holder: Holder::current(),
        }
    }

    /// Have another process of this account hold the lease.
    pub fn holder(mut self, holder: Holder) -> Self {
        self.holder = holder;
        self
    }

    /// The ID that the lease will have.
    pub fn id(&self) -> &LeaseId {
        &self.id
    }
}

/// Where a lease stands.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub enum State {
    /// In line.
    Waiting(Waiting),
    /// It holds this much: less than was asked for if that is more than the
    /// budget, or than one account may hold.
    Granted(Amount),
}

impl State {
    /// What was granted, if it was.
    pub fn granted(&self) -> Option<Amount> {
        match self {
            Self::Granted(amount) => Some(*amount),
            Self::Waiting(_) => None,
        }
    }
}

/// What a lease waits for.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct Waiting {
    /// What it will hold once granted.
    pub amount: Amount,
    /// How many are ahead of it.
    pub ahead: usize,
    /// Why it waits.
    pub reason: Reason,
}

/// Why a lease waits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Reason {
    /// Others are ahead of it.
    Turn,
    /// It is next, and what is free is not enough.
    Capacity,
    /// Its account already holds as much as one account may.
    AccountLimit,
    /// Something that a newer service knows and this library does not.
    #[serde(other)]
    Other,
}

/// The service that a [`Client`](crate::Client) reached.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Server {
    /// Whose budget it is.
    pub scope: Scope,
    /// The version of pitchfork.
    pub version: String,
    /// The operations it supports, by their name in the protocol. Those that
    /// this library needs are checked by the library.
    pub features: Vec<String>,
}

impl Server {
    /// Whether it supports an operation, such as `"snapshot"`.
    pub fn supports(&self, feature: &str) -> bool {
        self.features.iter().any(|f| f == feature)
    }
}

/// Whose budget a service looks after.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Scope {
    /// One for the whole machine, shared by its accounts.
    #[default]
    Machine,
    /// Something that a newer service knows and this library does not.
    #[serde(other)]
    Other,
}

/// The budget, who holds it and who waits for it.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[non_exhaustive]
pub struct Snapshot {
    /// All there is to share.
    #[serde(default)]
    pub budget: Limit,
    /// The most that this account may hold.
    #[serde(default)]
    pub account_limit: Limit,
    /// What is reserved.
    #[serde(default)]
    pub used: Amount,
    /// What the machine uses right now, reserved or not, where that is known.
    #[serde(default)]
    pub measured: Option<Amount>,
    /// Who holds a share.
    #[serde(default)]
    pub granted: Vec<Entry>,
    /// Who waits for one, in the order they will get it.
    #[serde(default)]
    pub waiting: Vec<Entry>,
}

/// A lease in a [`Snapshot`]. Those of other accounts show only the account,
/// the amount and the times.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[non_exhaustive]
pub struct Entry {
    /// The name of the account.
    pub account: String,
    /// What it holds or asks for.
    #[serde(flatten)]
    pub amount: Amount,
    /// When it was asked for, in seconds since the Unix epoch.
    #[serde(default)]
    pub since: u64,
    /// When it was granted, in seconds since the Unix epoch.
    #[serde(default)]
    pub granted_at: Option<u64>,
    /// Its ID.
    #[serde(default)]
    pub lease: Option<LeaseId>,
    /// What it is for.
    #[serde(default)]
    pub label: Option<String>,
    /// The process that holds it.
    #[serde(default)]
    pub pid: Option<u32>,
}
