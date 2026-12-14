//! The namespace registry: which project directory each namespace names.
//!
//! pitchfork records registrations in `registry.toml`, beside the user config,
//! so that `config add`, `proxy add` and the web UI never rewrite a file the
//! user maintains by hand. `[namespaces]` entries written in the user config
//! are read too. They win over a registry entry of the same name, and are
//! edited where they are.

use crate::Result;
use crate::env;
use crate::error::FileError;
use crate::pitchfork_toml::{
    NamespaceEntry, NamespaceEntryRaw, PitchforkToml, invalidate_config_cache,
};
use indexmap::IndexMap;
use miette::{IntoDiagnostic, WrapErr};
use serde::{Deserialize, Serialize};
use std::path::Path;

/// The namespace tables of a file; every other key is ignored.
#[derive(Default, Deserialize, Serialize)]
pub(crate) struct Registrations {
    #[serde(default)]
    pub(crate) namespaces: IndexMap<String, NamespaceEntryRaw>,
}

/// Held for as long as the value lives.
type Lock = Option<xx::fslock::LockFile>;

/// A missing file declares nothing. Any other failure to read it is an error,
/// including one that leaves its existence unknown.
fn read_file(path: &Path) -> Result<IndexMap<String, NamespaceEntry>> {
    let content = match std::fs::read_to_string(path) {
        Ok(content) => content,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(IndexMap::new()),
        Err(source) => {
            return Err(FileError::ReadError {
                path: path.to_path_buf(),
                source,
            }
            .into());
        }
    };
    let raw: Registrations = toml::from_str(&content)
        .into_diagnostic()
        .wrap_err_with(|| format!("failed to parse {}", path.display()))?;
    Ok(raw
        .namespaces
        .into_iter()
        .map(|(name, entry)| (name, entry.into()))
        .collect())
}

fn lock(path: &Path) -> Result<Lock> {
    xx::fslock::get(path, false)
        .into_diagnostic()
        .wrap_err_with(|| format!("failed to acquire lock on {}", path.display()))
}

fn read_locked(path: &Path) -> Result<IndexMap<String, NamespaceEntry>> {
    let _lock = lock(path)?;
    read_file(path)
}

/// The registry as it takes effect: every `registry.toml` entry, overridden by
/// those the user config declares itself.
///
/// Unreadable files are warned about. An unreadable registry is skipped, leaving
/// the hand-written entries; an unreadable user config leaves nothing, since
/// which registry entries it overrides is unknown.
pub fn merged() -> IndexMap<String, NamespaceEntry> {
    let warn = |e| {
        warn!("cannot read namespace registry: {e}");
    };
    let Ok(config) = read_locked(&env::PITCHFORK_GLOBAL_CONFIG_USER).map_err(warn) else {
        return IndexMap::new();
    };
    let mut all = read_locked(&env::PITCHFORK_NAMESPACE_REGISTRY)
        .map_err(warn)
        .unwrap_or_default();
    all.extend(config);
    all
}

/// The same registrations, for callers that treat a missing one as deleted: a
/// file that cannot be read is an error rather than an empty registry.
pub fn try_merged() -> Result<IndexMap<String, NamespaceEntry>> {
    let config = read_locked(&env::PITCHFORK_GLOBAL_CONFIG_USER)?;
    let mut all = read_locked(&env::PITCHFORK_NAMESPACE_REGISTRY)?;
    all.extend(config);
    Ok(all)
}

/// Both files, locked for a read-modify-write.
///
/// The user config is always locked before the registry. Nothing called while
/// this is held may read either file through its own lock: flock is per open
/// file description, so the process would deadlock against itself.
pub struct Editor {
    /// The user config, for its `[slugs]` and hand-written `[namespaces]`.
    pub config: PitchforkToml,
    registry: IndexMap<String, NamespaceEntry>,
    original_config: (
        IndexMap<String, NamespaceEntry>,
        IndexMap<String, crate::pitchfork_toml::SlugEntry>,
    ),
    original_registry: IndexMap<String, NamespaceEntry>,
    _registry_lock: Lock,
    _config_lock: Lock,
}

impl Editor {
    pub fn open() -> Result<Self> {
        let config_path = &*env::PITCHFORK_GLOBAL_CONFIG_USER;
        let registry_path = &*env::PITCHFORK_NAMESPACE_REGISTRY;
        if let Some(parent) = config_path.parent() {
            std::fs::create_dir_all(parent)
                .into_diagnostic()
                .wrap_err_with(|| {
                    format!("failed to create config directory {}", parent.display())
                })?;
        }
        let config_lock = lock(config_path)?;
        let registry_lock = lock(registry_path)?;
        let config = if config_path.exists() {
            let raw =
                std::fs::read_to_string(config_path).map_err(|source| FileError::ReadError {
                    path: config_path.to_path_buf(),
                    source,
                })?;
            PitchforkToml::parse_str(&raw, config_path)?
        } else {
            PitchforkToml::new(config_path.clone())
        };
        let registry = read_file(registry_path)?;
        Ok(Self {
            original_config: (config.namespaces.clone(), config.slugs.clone()),
            original_registry: registry.clone(),
            config,
            registry,
            _registry_lock: registry_lock,
            _config_lock: config_lock,
        })
    }

    /// Every registration in effect.
    pub fn entries(&self) -> impl Iterator<Item = (&String, &NamespaceEntry)> {
        self.config.namespaces.iter().chain(
            self.registry
                .iter()
                .filter(|(name, _)| !self.config.namespaces.contains_key(*name)),
        )
    }

    pub fn get(&self, name: &str) -> Option<&NamespaceEntry> {
        self.config
            .namespaces
            .get(name)
            .or_else(|| self.registry.get(name))
    }

    /// The entry for `name`, in whichever file holds it. A new one goes to the
    /// registry.
    pub fn entry_or_insert_with(
        &mut self,
        name: &str,
        new: impl FnOnce() -> NamespaceEntry,
    ) -> &mut NamespaceEntry {
        match self.config.namespaces.get_mut(name) {
            Some(entry) => entry,
            None => self.registry.entry(name.to_string()).or_insert_with(new),
        }
    }

    /// Unregister `name` from both files.
    pub fn remove(&mut self, name: &str) -> bool {
        let config = self.config.namespaces.shift_remove(name).is_some();
        let registry = self.registry.shift_remove(name).is_some();
        config || registry
    }

    /// Remove only the entry [`Self::get`] returns, uncovering any registry
    /// entry that a hand-written one was overriding.
    pub fn remove_visible(&mut self, name: &str) {
        if self.config.namespaces.shift_remove(name).is_none() {
            self.registry.shift_remove(name);
        }
    }

    /// Every entry of both files, including registry entries that a
    /// hand-written one overrides.
    pub fn all_mut(&mut self) -> impl Iterator<Item = (&String, &mut NamespaceEntry)> {
        self.config
            .namespaces
            .iter_mut()
            .chain(self.registry.iter_mut())
    }

    /// Drop the entries of either file that `keep` rejects, judging each on
    /// its own: a stale entry must not take another of the same name with it.
    pub fn retain(&mut self, mut keep: impl FnMut(&str, &mut NamespaceEntry) -> bool) {
        self.config
            .namespaces
            .retain(|name, entry| keep(name, entry));
        self.registry.retain(|name, entry| keep(name, entry));
    }

    /// Write whichever files changed.
    pub fn save(&self) -> Result<()> {
        // The registry first: an entry only ever leaves the user config for it,
        // so a failure in between cannot lose a registration.
        if self.registry != self.original_registry {
            write_registry(&env::PITCHFORK_NAMESPACE_REGISTRY, &self.registry)?;
        }
        if (&self.config.namespaces, &self.config.slugs)
            != (&self.original_config.0, &self.original_config.1)
        {
            self.config.write_unlocked()?;
        }
        Ok(())
    }
}

fn write_registry(path: &Path, entries: &IndexMap<String, NamespaceEntry>) -> Result<()> {
    let raw = Registrations {
        namespaces: entries
            .iter()
            .map(|(name, entry)| (name.clone(), entry.into()))
            .collect(),
    };
    let content = toml::to_string(&raw).map_err(|source| FileError::SerializeError {
        path: path.to_path_buf(),
        source,
    })?;
    xx::file::write(path, content).map_err(|e| FileError::WriteError {
        path: path.to_path_buf(),
        details: Some(e.to_string()),
    })?;
    // `sudo pitchfork proxy add` must not leave the user a root-owned file.
    #[cfg(unix)]
    if nix::unistd::Uid::effective().is_root()
        && let Some(parent) = path.parent()
        && let Ok(meta) = std::fs::metadata(parent)
    {
        use std::os::unix::fs::MetadataExt;
        if let Err(e) = std::os::unix::fs::chown(path, Some(meta.uid()), Some(meta.gid())) {
            warn!("cannot set the owner of {}: {e}", path.display());
        }
    }
    invalidate_config_cache();
    Ok(())
}
