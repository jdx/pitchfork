//! Stands in for `join.rs` where there is no shared budget yet.
#![allow(dead_code)]

use crate::budget::protocol::{Amount, LeaseStatus, Snapshot};

/// Never made here.
#[derive(Debug)]
pub enum MachineLease {}

pub enum Waiting<'a> {
    InLine(&'a LeaseStatus),
    Full(&'a Error),
}

#[derive(Debug)]
pub enum Joined {
    Granted(MachineLease),
    Cancelled,
    Without(Error),
}

#[derive(Debug, thiserror::Error)]
#[error("a shared budget is not supported on this platform")]
pub struct Error;

impl MachineLease {
    pub fn amount(&self) -> Amount {
        match *self {}
    }

    pub fn hand_over(&self, _pid: u32) {
        match *self {}
    }

    pub fn release(&self) {
        match *self {}
    }

    pub fn release_in_background(&self) {
        match *self {}
    }
}

pub fn installed() -> bool {
    false
}

pub fn acquire(
    _label: &str,
    _amount: Amount,
    _pid: u32,
    _cancelled: impl Fn() -> bool,
    _waiting: impl FnMut(Waiting),
) -> Joined {
    Joined::Without(Error)
}

pub fn snapshot() -> Option<Result<Snapshot, Error>> {
    None
}
