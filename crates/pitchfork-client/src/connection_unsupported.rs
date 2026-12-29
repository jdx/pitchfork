//! Stands in for the connection where there is no budget service.

use crate::types::Server;
use crate::wire::{Op, Status};
use crate::{Error, Result};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Never exists.
#[derive(Debug)]
pub enum Connection {}

pub fn default_socket() -> PathBuf {
    PathBuf::new()
}

impl Connection {
    pub fn open(_: &Path, _: Duration) -> Result<Self> {
        Err(Error::Unsupported("there is none for this platform".into()))
    }

    pub fn server(&self) -> &Server {
        match *self {}
    }

    pub fn request<T>(&mut self, _: &Op, _: Duration) -> Result<T> {
        match *self {}
    }

    pub fn news(&mut self) -> Result<Vec<Status>> {
        match *self {}
    }

    pub fn check(&mut self, _: Duration) -> Result<Duration> {
        match *self {}
    }

    pub fn sleep(&self, _: Duration) -> Result<()> {
        match *self {}
    }
}
