//! What the budget service and its clients say to each other.
//!
//! Each message is one line of JSON over a Unix socket. A client sends
//! requests, `{"id": 1, "op": "reserve", ...}`, and gets one reply for each,
//! `{"id": 1, "ok": {...}}` or `{"id": 1, "error": {"code": ..., "message":
//! ...}}`. In between, the service sends `{"event": "lease", ...}` when a
//! waiting lease of that connection changes.
//!
//! Accounts upgrade at different times, so both sides ignore fields they do
//! not know, and an operation the service does not know is answered with
//! `unsupported` rather than ending the connection.

use serde::{Deserialize, Serialize};

/// Raised only for a change older clients cannot work with.
pub const PROTOCOL: u32 = 1;

/// The longest line either side accepts.
pub const MAX_LINE: usize = 64 * 1024;

/// A request, without its `id`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Op {
    /// Must come first on a connection.
    Hello {
        protocol: u32,
        /// The client's own process ID, which the service compares with what
        /// the kernel says to notice a client with its own process IDs.
        pid: u32,
    },
    /// Ask for a share of the budget. Answered with a [`LeaseStatus`].
    Reserve {
        /// An ID for the lease, 32 random hexadecimal digits. With it a
        /// request can be repeated or released when its answer was lost: the
        /// account has at most one lease of an ID. The service chooses one if
        /// it is missing.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        lease: Option<String>,
        label: String,
        #[serde(default)]
        cpu: f64,
        #[serde(default)]
        memory: u64,
        /// The process that holds the lease: it ends when this one does.
        pid: u32,
        /// When that process started, as the client read it, so that a reused
        /// process ID is not taken for it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        start: Option<u64>,
    },
    /// Follow an earlier lease on this connection, for example after the
    /// service restarted, and optionally pass it to another process.
    Claim {
        lease: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pid: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        start: Option<u64>,
    },
    /// End a lease, waiting or granted. Ending one that is gone is no error.
    Release { lease: String },
    /// Answered with a [`Snapshot`].
    Snapshot,
}

/// The names of the operations, as told to clients in [`Hello`].
pub const FEATURES: &[&str] = &["reserve", "claim", "release", "snapshot"];

/// Answer to [`Op::Hello`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Hello {
    pub protocol: u32,
    pub version: String,
    pub features: Vec<String>,
}

/// An amount of CPU, in cores, and memory, in bytes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Amount {
    #[serde(default)]
    pub cpu: f64,
    #[serde(default)]
    pub memory: u64,
}

impl std::ops::Add for Amount {
    type Output = Self;
    fn add(self, other: Self) -> Self {
        Self {
            cpu: self.cpu + other.cpu,
            memory: self.memory.saturating_add(other.memory),
        }
    }
}

/// A budget or a limit. A resource that is absent is not limited.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Limit {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Granted,
    Waiting,
    /// Released, or its holder ended.
    Gone,
}

/// Why a lease waits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    /// Others are ahead of it.
    Turn,
    /// It is next, and what is free is not enough.
    Capacity,
    /// Its account already holds as much as one account may.
    AccountLimit,
    /// A reason added by a newer service.
    #[serde(other)]
    Other,
}

/// Where a lease stands.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LeaseStatus {
    pub lease: String,
    pub state: State,
    /// What the lease reserves, or will once granted: less than was asked
    /// for if that was more than the account may hold.
    #[serde(flatten)]
    pub amount: Amount,
    /// How many are ahead of it, while it waits.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ahead: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<Reason>,
}

/// A lease as shown to an account. Other accounts' leases come without what
/// they are for, which can be a command line with secrets in it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    pub account: String,
    #[serde(flatten)]
    pub amount: Amount,
    /// When it was asked for, in seconds since the Unix epoch.
    pub since: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub granted_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lease: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
}

/// The budget and who holds and waits for it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Snapshot {
    pub budget: Limit,
    /// The most the asking account may hold.
    pub account_limit: Limit,
    pub used: Amount,
    /// What the whole machine uses right now, reserved or not.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub measured: Option<Amount>,
    pub granted: Vec<Entry>,
    /// In the order they will be granted.
    pub waiting: Vec<Entry>,
}

/// Fixed error codes. Clients act on these; the message is for people.
pub mod code {
    pub const INVALID: &str = "invalid_request";
    pub const UNSUPPORTED: &str = "unsupported";
    pub const INCOMPATIBLE: &str = "incompatible";
    pub const LEASE_LOST: &str = "lease_lost";
    pub const HOLDER: &str = "invalid_holder";
    pub const TOO_MANY: &str = "too_many";
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Failure {
    pub code: String,
    pub message: String,
}

impl Failure {
    pub fn new(code: &str, message: impl Into<String>) -> Self {
        Self {
            code: code.to_string(),
            message: message.into(),
        }
    }
}
