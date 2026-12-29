#[macro_use]
extern crate log;

pub mod boot_manager;
pub mod budget;
pub mod cli;
pub mod config_types;
#[cfg(windows)]
pub mod console_ctrl;
pub mod daemon;
pub mod daemon_id;
pub mod daemon_list;
pub mod daemon_status;
pub mod deprecated;
pub mod deps;
pub mod env;
pub mod error;
pub mod extra_configs;
pub mod inherited_fds;
pub mod ipc;
pub mod log_jq;
pub mod log_parse;
pub mod log_store;
pub mod logger;
pub mod namespace_registry;
pub mod pitchfork_toml;
pub mod procs;
pub mod program_status;
pub mod proxy;
pub mod resources;
pub mod settings;
pub mod shell;
pub mod state_file;
pub mod supervisor;
pub mod template;
pub mod tls;
pub mod trust;
pub mod tui;
pub mod ui;
pub mod watch_files;
pub mod web;
#[cfg(windows)]
pub mod win_job;

pub use jdx_err::Result;
