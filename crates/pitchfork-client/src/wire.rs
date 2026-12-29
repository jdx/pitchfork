//! The messages of the protocol, as described in docs/reference/budget-protocol.md
//! of pitchfork. A field that this library does not need is not listed.
#![cfg_attr(not(unix), allow(dead_code))]

use crate::types::{Amount, Reason, Scope, State, Waiting};
use crate::{Error, Result};
use serde::{Deserialize, Serialize};

/// The version of the protocol that this library speaks.
pub const PROTOCOL: u32 = 1;

#[derive(Debug, Serialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Op<'a> {
    Hello {
        protocol: u32,
        pid: u32,
    },
    Reserve {
        lease: &'a str,
        label: &'a str,
        cpu: f64,
        memory: u64,
        pid: u32,
        #[serde(skip_serializing_if = "Option::is_none")]
        start: Option<u64>,
    },
    Claim {
        lease: &'a str,
    },
    Release {
        lease: &'a str,
    },
    Snapshot,
}

impl Op<'_> {
    /// Its name among the features of a service. All have to support `hello`.
    pub fn feature(&self) -> Option<&'static str> {
        match self {
            Self::Hello { .. } => None,
            Self::Reserve { .. } => Some("reserve"),
            Self::Claim { .. } => Some("claim"),
            Self::Release { .. } => Some("release"),
            Self::Snapshot => Some("snapshot"),
        }
    }
}

#[derive(Debug, Deserialize)]
pub struct Hello {
    pub protocol: u32,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub features: Vec<String>,
    #[serde(default)]
    pub scope: Scope,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
enum WireState {
    Granted,
    Waiting,
    Gone,
    /// From a newer service. Not granted, so it can only be waited for.
    #[serde(other)]
    Other,
}

/// Where a lease stands, as answered and as announced later.
#[derive(Debug, Deserialize)]
pub struct Status {
    pub lease: String,
    state: WireState,
    #[serde(flatten)]
    amount: Amount,
    #[serde(default)]
    ahead: Option<usize>,
    #[serde(default)]
    reason: Option<Reason>,
}

impl Status {
    pub fn state(&self) -> Result<State> {
        match self.state {
            WireState::Granted => Ok(State::Granted(self.amount)),
            WireState::Gone => Err(Error::LeaseLost),
            WireState::Waiting | WireState::Other => Ok(State::Waiting(Waiting {
                amount: self.amount,
                ahead: self.ahead.unwrap_or(0),
                reason: self.reason.unwrap_or(Reason::Other),
            })),
        }
    }
}

#[derive(Debug, Deserialize)]
pub struct Failure {
    pub code: String,
    #[serde(default)]
    pub message: String,
}

impl From<Failure> for Error {
    fn from(Failure { code, message }: Failure) -> Self {
        match code.as_str() {
            "invalid_request" => Self::InvalidRequest(message),
            "unsupported" => Self::Unsupported(message),
            "incompatible" => Self::Incompatible(message),
            "lease_lost" => Self::LeaseLost,
            "invalid_holder" => Self::InvalidHolder(message),
            "too_many" => Self::TooMany(message),
            _ => Self::Refused { code, message },
        }
    }
}
