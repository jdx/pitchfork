/// Why something failed. Only the kind is stable, the texts are for people.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// Nothing answers: there is no shared budget on this machine, or its
    /// service is stopped. It can be back in a moment if it is restarting.
    #[error("no pitchfork budget service is running")]
    NotRunning,
    /// The service is there, and this account may not use it.
    #[error("this account may not use pitchfork's shared budget")]
    NotPermitted,
    /// The service speaks another version of the protocol, or something else
    /// answers in its place.
    #[error("pitchfork's budget service is not compatible with this program: {0}")]
    Incompatible(String),
    /// The service is compatible and lacks what was asked for, or cannot be
    /// used from here. Nothing was reserved.
    #[error("not supported by pitchfork's budget service: {0}")]
    Unsupported(String),
    /// This account has as many requests waiting, leases or connections as one
    /// account may. Nothing was reserved, and there is room again once others
    /// end.
    #[error("too many reservations at once: {0}")]
    TooMany(String),
    /// The lease does not exist: it was released, its holder ended, or the
    /// service has lost track of it.
    #[error("the reservation no longer exists")]
    LeaseLost,
    /// The process that should hold the lease does not run, or belongs to
    /// another account.
    #[error("a reservation needs a running process of this account: {0}")]
    InvalidHolder(String),
    /// The request makes no sense, such as a negative amount.
    #[error("invalid request: {0}")]
    InvalidRequest(String),
    /// Refused for a reason that a newer service has and this library does not
    /// know.
    #[error("refused by pitchfork's budget service ({code}): {message}")]
    #[non_exhaustive]
    Refused {
        /// The error code of the protocol.
        code: String,
        /// What the service says about it.
        message: String,
    },
    /// The service did not answer in time.
    #[error("pitchfork's budget service does not answer")]
    TimedOut,
    /// The service hung up, as when it restarts.
    #[error("lost the connection to pitchfork's budget service")]
    Disconnected,
    /// Any other failure of the connection.
    #[error("cannot talk to pitchfork's budget service: {0}")]
    Io(#[source] std::io::Error),
}

impl Error {
    /// Whether the service is away or stuck, and the same call can succeed
    /// once it is back.
    pub fn is_temporary(&self) -> bool {
        matches!(self, Self::NotRunning | Self::TimedOut | Self::Disconnected)
    }
}
