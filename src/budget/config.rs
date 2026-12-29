//! Where the budget service keeps its files, and its configuration.

use crate::Result;
use crate::budget::protocol::Limit;
use crate::config_types::MemoryLimit;
use miette::{Context, IntoDiagnostic, bail};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;

/// How much of each resource one account may hold, in percent, unless
/// configured otherwise.
pub const DEFAULT_ACCOUNT_SHARE: u8 = 75;

/// The files of one budget service.
#[derive(Debug, Clone)]
pub struct Paths {
    pub config: PathBuf,
    /// Holds the socket. Only the service's administrator can write to it, so
    /// no other account can put a socket of its own there.
    pub dir: PathBuf,
}

impl Paths {
    /// The machine's service, or the one in `PITCHFORK_BUDGET_DIR`.
    pub fn locate() -> Self {
        match std::env::var_os("PITCHFORK_BUDGET_DIR").filter(|dir| !dir.is_empty()) {
            Some(dir) => {
                let dir = PathBuf::from(dir);
                Self {
                    config: dir.join("budget.toml"),
                    dir,
                }
            }
            None => Self {
                config: PathBuf::from("/etc/pitchfork/budget.toml"),
                dir: PathBuf::from(if cfg!(target_os = "macos") {
                    "/var/run/pitchfork"
                } else {
                    "/run/pitchfork"
                }),
            },
        }
    }

    pub fn socket(&self) -> PathBuf {
        self.dir.join("budget.sock")
    }

    /// What the service remembers over a restart. Its own directory, the only
    /// one the service can write to once it has given up root.
    pub fn state_dir(&self) -> PathBuf {
        self.dir.join("state")
    }

    /// Whether the service is installed, running or not.
    pub fn installed(&self) -> bool {
        self.config.exists() || self.socket().exists()
    }
}

/// `budget.toml`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// CPU cores to share.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu: Option<f64>,
    /// Memory to share, e.g. `"200GB"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory: Option<String>,
    /// How much of each resource one account may hold, in percent.
    #[serde(default = "default_account_share")]
    pub account_share: u8,
    /// Let only members of this group connect. Any account may otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    /// Exceptions, by account name.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub accounts: BTreeMap<String, Account>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Account {
    /// How much of each resource this account may hold, in percent.
    pub share: u8,
}

fn default_account_share() -> u8 {
    DEFAULT_ACCOUNT_SHARE
}

impl Default for Config {
    fn default() -> Self {
        Self {
            cpu: None,
            memory: None,
            account_share: DEFAULT_ACCOUNT_SHARE,
            group: None,
            accounts: BTreeMap::new(),
        }
    }
}

impl Config {
    pub fn read(path: &std::path::Path) -> Result<Self> {
        let text = std::fs::read_to_string(path)
            .into_diagnostic()
            .wrap_err_with(|| format!("cannot read {}", path.display()))?;
        let config: Self = toml::from_str(&text)
            .into_diagnostic()
            .wrap_err_with(|| format!("{} is not valid", path.display()))?;
        config
            .budget()
            .wrap_err_with(|| format!("{} is not valid", path.display()))?;
        Ok(config)
    }

    /// The budget, checked together with the rest of the configuration.
    pub fn budget(&self) -> Result<Limit> {
        if let Some(cpu) = self.cpu
            && !(cpu.is_finite() && cpu > 0.0)
        {
            bail!("cpu must be a positive number of cores, not {cpu}");
        }
        let memory = match &self.memory {
            Some(text) => match text.trim().parse::<MemoryLimit>() {
                Ok(MemoryLimit(bytes)) if bytes > 0 => Some(bytes),
                Ok(_) => {
                    bail!("memory must be more than nothing");
                }
                Err(e) => {
                    bail!("memory {text:?} is not a size such as \"200GB\": {e}");
                }
            },
            None => None,
        };
        if self.cpu.is_none() && memory.is_none() {
            bail!("set cpu, memory or both");
        }
        let shares = self.accounts.values().map(|a| a.share);
        if let Some(share) = shares
            .chain([self.account_share])
            .find(|share| !(1..=100).contains(share))
        {
            bail!("an account's share must be from 1 to 100 percent, not {share}");
        }
        Ok(Limit {
            cpu: self.cpu,
            memory,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> Result<Limit> {
        toml::from_str::<Config>(text).into_diagnostic()?.budget()
    }

    #[test]
    fn a_budget_needs_a_valid_amount_and_shares() {
        let budget = parse("cpu = 48\nmemory = \"200GB\"").unwrap();
        assert_eq!(budget.cpu, Some(48.0));
        assert_eq!(budget.memory, Some(200_000_000_000));
        assert_eq!(parse("cpu = 1.5").unwrap().memory, None);
        for invalid in [
            "",
            "cpu = 0",
            "cpu = -4",
            "cpu = nan",
            "memory = \"lots\"",
            "cpu = 4\naccount_share = 0",
            "cpu = 4\naccount_share = 101",
            "cpu = 4\n[accounts.ci]\nshare = 0",
            "cpu = 4\ncores = 8",
        ] {
            assert!(parse(invalid).is_err(), "{invalid:?} was accepted");
        }
    }

    #[test]
    fn a_written_config_reads_back_the_same() {
        let config = Config {
            cpu: Some(48.0),
            memory: Some("200GB".into()),
            group: Some("builders".into()),
            accounts: [("ci".to_string(), Account { share: 90 })].into(),
            ..Config::default()
        };
        let text = toml::to_string(&config).unwrap();
        assert_eq!(toml::from_str::<Config>(&text).unwrap(), config);
    }
}
