//! Reserve CPU and memory from the budget that [pitchfork] shares between the
//! programs and accounts of a machine, so that together they do not start more
//! than it can take.
//!
//! An administrator sets the budget up once, with `sudo pitchfork budget
//! enable`. This library asks it for a share. It blocks, needs no async
//! runtime, prints nothing, and never starts pitchfork: where there is no
//! budget, [`Client::connect`] says so and the program can go its own way.
//!
//! ```no_run
//! use pitchfork_client::{Amount, Client, Error, Request, State};
//! use std::time::Duration;
//!
//! # fn build() {}
//! # fn main() -> Result<(), Error> {
//! let client = match Client::connect() {
//!     Ok(client) => client,
//!     Err(Error::NotRunning) => return Ok(build()), // no shared budget here
//!     Err(e) => return Err(e),
//! };
//! let request = Request::new("nightly build", Amount::new(8.0, 16 << 30));
//! let mut lease = client.reserve(&request)?;
//! let amount = loop {
//!     match lease.wait(Duration::from_secs(60))? {
//!         State::Granted(amount) => break amount,
//!         State::Waiting(waiting) => println!("{} ahead", waiting.ahead),
//!         _ => {}
//!     }
//! };
//! println!("{} cores and {} bytes", amount.cpu, amount.memory);
//! build();
//! lease.release()?;
//! # Ok(())
//! # }
//! ```
//!
//! # How long a lease lasts
//!
//! A lease belongs to a process, its [`Holder`], and ends when it is released
//! or that process ends. Nothing else ends it: not dropping the [`Lease`], and
//! not a restart of the budget service. So a process that lives on after the
//! work, such as a server, has to call [`Lease::release`], and again if that
//! fails.
//!
//! A program that must not leave a share behind also has to look at
//! [`Client::reserve`] failing halfway: see there.
//!
//! # Versions
//!
//! The library and pitchfork can be updated in any order. They speak a
//! [documented protocol], in which either side ignores what it does not know.
//! An operation that the running service lacks fails with
//! [`Error::Unsupported`] before anything is reserved.
//!
//! # Platforms
//!
//! Linux and macOS. On other Unix systems the library compiles and looks for
//! the service too, and normally finds none: [`Error::NotRunning`]. Elsewhere,
//! as on Windows, it compiles and connecting fails with [`Error::Unsupported`].
//!
//! [pitchfork]: https://pitchfork.jdx.dev
//! [documented protocol]: https://pitchfork.jdx.dev/reference/budget-protocol
#![warn(missing_docs)]
// A library has no business in the output of the program that uses it.
#![deny(clippy::print_stdout, clippy::print_stderr)]

/// Has the examples in it tested.
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct Readme;

mod client;
#[cfg(unix)]
mod connection;
#[cfg(not(unix))]
#[path = "connection_unsupported.rs"]
mod connection;
mod error;
#[cfg(unix)]
mod process;
mod types;
mod wire;

pub use client::{Client, ClientBuilder, Lease};
pub use error::Error;
pub use types::{
    Amount, Entry, Holder, LeaseId, Limit, Reason, Request, Scope, Server, Snapshot, State, Waiting,
};

/// What this library's functions return.
pub type Result<T> = std::result::Result<T, Error>;
