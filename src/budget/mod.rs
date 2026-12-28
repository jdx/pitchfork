//! One CPU and memory budget shared by every account on a machine.
//!
//! `settings.supervisor.resources` is a budget of one supervisor, so of one
//! account. This one belongs to the machine: a small service (`pitchfork
//! budget serve`), installed by an administrator, keeps the reservations of
//! every account and decides when each may start. It runs no commands.
//!
//! `pitchfork exec` and daemons with `resources` reserve from their own
//! supervisor's budget first and then from this one, always in that order.
//! Where the service is not installed nothing here is used.

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub mod client;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub mod config;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub mod install;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub mod join;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub mod ledger;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub mod process;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub mod server;

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
#[path = "join_unsupported.rs"]
pub mod join;

// Its names are used where there is no service, but nothing is said.
#[cfg_attr(not(any(target_os = "linux", target_os = "macos")), allow(dead_code))]
pub mod protocol;
