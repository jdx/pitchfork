//! The budget service, run as it is installed except for its directory and
//! that it stays in the account of the tests.
#![allow(dead_code)]

use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Child, Command, Stdio};

pub struct Service {
    pub dir: tempfile::TempDir,
    pub process: Option<Child>,
}

impl Service {
    pub fn start(config: &str) -> Self {
        let dir = tempfile::Builder::new()
            .prefix("pf")
            .tempdir_in("/tmp")
            .unwrap();
        std::fs::write(dir.path().join("budget.toml"), config).unwrap();
        let mut service = Self { dir, process: None };
        service.run();
        service
    }

    pub fn command(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_pitchfork"));
        command
            .args(["budget", "serve"])
            .env("PITCHFORK_BUDGET_DIR", self.dir.path())
            .stderr(Stdio::piped());
        command
    }

    pub fn run(&mut self) {
        let mut process = self.command().spawn().unwrap();
        let mut line = String::new();
        let mut log = BufReader::new(process.stderr.take().unwrap());
        while !line.contains("listening") {
            line.clear();
            assert_ne!(log.read_line(&mut line).unwrap(), 0, "it did not start");
        }
        std::thread::spawn(move || for _ in log.lines() {});
        self.process = Some(process);
    }

    pub fn kill(&mut self) {
        let mut process = self.process.take().unwrap();
        process.kill().unwrap();
        process.wait().unwrap();
    }

    pub fn path(&self) -> &Path {
        self.dir.path()
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        if self.process.is_some() {
            self.kill();
        }
    }
}
