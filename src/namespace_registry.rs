//! The namespace registry: which project directory each namespace names.
//!
//! Registrations live in `registry.toml`, beside the user config, so that
//! `config add`, `proxy add` and the web UI do not keep rewriting a file the
//! user maintains by hand. `[namespaces]` entries in the user config, left by
//! earlier versions or written by hand, are read for names the registry lacks,
//! and the next change to any registration moves them into the registry.

use crate::Result;
use crate::env;
use crate::error::FileError;
use crate::pitchfork_toml::{
    NamespaceEntry, NamespaceEntryRaw, PitchforkToml, invalidate_config_cache,
};
use indexmap::IndexMap;
use jdx_err::WrapErr;
use serde::{Deserialize, Serialize};
use std::ops::Range;
use std::path::Path;
use toml_edit::{Document, DocumentMut, Item, Key};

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
            return Err(jdx_err::Report::diagnostic(FileError::ReadError {
                path: path.to_path_buf(),
                source,
            }));
        }
    };
    let raw: Registrations =
        toml::from_str(&content).wrap_err_with(|| format!("failed to parse {}", path.display()))?;
    Ok(raw
        .namespaces
        .into_iter()
        .map(|(name, entry)| (name, entry.into()))
        .collect())
}

fn lock(path: &Path) -> Result<Lock> {
    xx::fslock::get(path, false)
        .wrap_err_with(|| format!("failed to acquire lock on {}", path.display()))
}

fn read_locked(path: &Path) -> Result<IndexMap<String, NamespaceEntry>> {
    let _lock = lock(path)?;
    read_file(path)
}

/// The registrations in effect, given what each file declares.
///
/// The registry always wins. A user config entry counts only for a name the
/// registry lacks, so which one is in effect never depends on the filesystem.
pub(crate) fn combine(
    config: IndexMap<String, NamespaceEntry>,
    mut registry: IndexMap<String, NamespaceEntry>,
) -> IndexMap<String, NamespaceEntry> {
    for (name, entry) in config {
        registry.entry(name).or_insert(entry);
    }
    registry
}

/// The registry as it takes effect: `registry.toml`, plus what only the user
/// config still declares.
///
/// An unreadable file is warned about and skipped.
pub fn merged() -> IndexMap<String, NamespaceEntry> {
    let read = |path| {
        read_locked(path)
            .map_err(|e| warn!("cannot read namespace registry: {e}"))
            .unwrap_or_default()
    };
    let config = read(&env::PITCHFORK_GLOBAL_CONFIG_USER);
    combine(config, read(&env::PITCHFORK_NAMESPACE_REGISTRY))
}

/// The same registrations, for callers that treat a missing one as deleted: a
/// file that cannot be read is an error rather than an empty registry.
pub fn try_merged() -> Result<IndexMap<String, NamespaceEntry>> {
    let config = read_locked(&env::PITCHFORK_GLOBAL_CONFIG_USER)?;
    let registry = read_locked(&env::PITCHFORK_NAMESPACE_REGISTRY)?;
    Ok(combine(config, registry))
}

/// Both files, locked for a read-modify-write.
///
/// The user config is always locked before the registry. Nothing called while
/// this is held may read either file through its own lock: flock is per open
/// file description, so the process would deadlock against itself.
pub struct Editor {
    /// The user config, for its `[slugs]`. Its `[namespaces]` are taken out.
    pub config: PitchforkToml,
    namespaces: IndexMap<String, NamespaceEntry>,
    /// What the user config declared itself, waiting to be moved.
    hand_written: IndexMap<String, NamespaceEntry>,
    /// What the registry file held.
    registered: IndexMap<String, NamespaceEntry>,
    original: IndexMap<String, NamespaceEntry>,
    original_slugs: IndexMap<String, crate::pitchfork_toml::SlugEntry>,
    _registry_lock: Lock,
    _config_lock: Lock,
}

impl Editor {
    pub fn open() -> Result<Self> {
        let config_path = &*env::PITCHFORK_GLOBAL_CONFIG_USER;
        let registry_path = &*env::PITCHFORK_NAMESPACE_REGISTRY;
        if let Some(parent) = config_path.parent() {
            std::fs::create_dir_all(parent).wrap_err_with(|| {
                format!("failed to create config directory {}", parent.display())
            })?;
        }
        let config_lock = lock(config_path)?;
        let registry_lock = lock(registry_path)?;
        let mut config = if config_path.exists() {
            let raw = std::fs::read_to_string(config_path).map_err(|source| {
                jdx_err::Report::diagnostic(FileError::ReadError {
                    path: config_path.to_path_buf(),
                    source,
                })
            })?;
            PitchforkToml::parse_str(&raw, config_path)?
        } else {
            PitchforkToml::new(config_path.clone())
        };
        let hand_written = std::mem::take(&mut config.namespaces);
        let registered = read_file(registry_path)?;
        let namespaces = combine(hand_written.clone(), registered.clone());
        Ok(Self {
            original: namespaces.clone(),
            original_slugs: config.slugs.clone(),
            config,
            namespaces,
            hand_written,
            registered,
            _registry_lock: registry_lock,
            _config_lock: config_lock,
        })
    }

    /// Every registration in effect.
    pub fn entries(&self) -> impl Iterator<Item = (&String, &NamespaceEntry)> {
        self.namespaces.iter()
    }

    pub fn get(&self, name: &str) -> Option<&NamespaceEntry> {
        self.namespaces.get(name)
    }

    pub fn entry_or_insert_with(
        &mut self,
        name: &str,
        new: impl FnOnce() -> NamespaceEntry,
    ) -> &mut NamespaceEntry {
        self.namespaces.entry(name.to_string()).or_insert_with(new)
    }

    /// Unregister `name`.
    pub fn remove(&mut self, name: &str) -> bool {
        self.namespaces.shift_remove(name).is_some()
    }

    pub fn all_mut(&mut self) -> impl Iterator<Item = (&String, &mut NamespaceEntry)> {
        self.namespaces.iter_mut()
    }

    /// Drop the entries that `keep` rejects.
    pub fn retain(&mut self, mut keep: impl FnMut(&str, &mut NamespaceEntry) -> bool) {
        self.namespaces.retain(|name, entry| keep(name, entry));
    }

    /// Write what changed. A change to any registration also moves the user
    /// config's `[namespaces]` into the registry.
    pub fn save(&mut self) -> Result<()> {
        if self.namespaces != self.original {
            // The registry first, so that a failure in between cannot lose a
            // registration.
            write_registry(&env::PITCHFORK_NAMESPACE_REGISTRY, &self.namespaces)?;
            if !self.hand_written.is_empty() {
                for (name, entry) in &self.hand_written {
                    if let Some(kept) = self.registered.get(name)
                        && kept != entry
                    {
                        warn!(
                            "ignoring [namespaces.{name}] in the user config: registry.toml already registers it at {}",
                            kept.dir.display()
                        );
                    }
                }
                let path = &*env::PITCHFORK_GLOBAL_CONFIG_USER;
                match strip_namespaces(path) {
                    Ok(()) => self.hand_written.clear(),
                    // A config that cannot be written (a Nix store link, say)
                    // keeps its entries, as long as they do not undo the change.
                    Err(e) => {
                        // Copies of what stays behind would override later
                        // edits of the user config.
                        let mut kept = self.namespaces.clone();
                        kept.retain(|name, entry| {
                            self.registered.contains_key(name)
                                || self.hand_written.get(name) != Some(entry)
                        });
                        let left = self.hand_written.clone();
                        if combine(left, kept.clone()) != self.namespaces {
                            // A change that fails must leave nothing behind:
                            // dropping a registry entry alone would uncover the
                            // user config's, which may name another project.
                            write_registry(&env::PITCHFORK_NAMESPACE_REGISTRY, &self.registered)?;
                            return Err(e.wrap_err(format!(
                                "cannot remove [namespaces] from {}, which still declares what was changed",
                                path.display()
                            )));
                        }
                        write_registry(&env::PITCHFORK_NAMESPACE_REGISTRY, &kept)?;
                        warn!("cannot move [namespaces] out of {}: {e:?}", path.display());
                    }
                }
            }
        }
        if self.config.slugs != self.original_slugs {
            self.config.namespaces = std::mem::take(&mut self.hand_written);
            self.config.write_unlocked()?;
        }
        Ok(())
    }
}

/// Delete the `[namespaces]` tables of `path`, leaving the rest as written.
fn strip_namespaces(path: &Path) -> Result<()> {
    let content = std::fs::read_to_string(path).map_err(|source| {
        jdx_err::Report::diagnostic(FileError::ReadError {
            path: path.to_path_buf(),
            source,
        })
    })?;
    let Some(kept) = without_namespaces(&content)
        .wrap_err_with(|| format!("failed to parse {}", path.display()))?
    else {
        return Ok(());
    };
    xx::file::write(path, kept).map_err(|e| {
        jdx_err::Report::diagnostic(FileError::WriteError {
            path: path.to_path_buf(),
            details: Some(e.to_string()),
        })
    })?;
    invalidate_config_cache();
    Ok(())
}

/// `content` without the lines that declare `namespaces`, or `None` when it
/// declares none.
///
/// Every other line is kept byte for byte, so that no comment can move. Comments
/// on the removed lines, and those directly above a removed header, go too.
fn without_namespaces(content: &str) -> Result<Option<String>> {
    let doc = Document::parse(content)?;
    let Some((key, item)) = doc.as_table().get_key_value("namespaces") else {
        return Ok(None);
    };
    let mut spans = Vec::new();
    collect_spans(key, item, &mut spans);

    let lines: Vec<&str> = content.split_inclusive('\n').collect();
    let line_of = |offset: usize| content[..offset].matches('\n').count();
    let mut removed = vec![false; lines.len()];
    for span in spans.into_iter().filter(|span| !span.is_empty()) {
        removed[line_of(span.start)..=line_of(span.end - 1)].fill(true);
    }
    for header in 0..lines.len() {
        if removed[header] && lines[header].trim_start().starts_with('[') {
            for above in (0..header).rev() {
                if !lines[above].trim_start().starts_with('#') {
                    break;
                }
                removed[above] = true;
            }
        }
    }

    let mut kept = String::new();
    let mut after_removal = false;
    for (line, removed) in lines.iter().zip(removed) {
        // Do not leave two blank lines where a table stood between them.
        let doubled = after_removal
            && line.trim().is_empty()
            && (kept.is_empty() || kept.ends_with("\n\n") || kept.ends_with("\n\r\n"));
        if !removed && !doubled {
            kept.push_str(line);
        }
        after_removal = removed || doubled;
    }

    // Cutting lines must change nothing else. Should some layout defeat it,
    // rewrite from the parsed document instead.
    let mut expected: toml::Table = toml::from_str(content)?;
    expected.remove("namespaces");
    if toml::from_str::<toml::Table>(&kept).ok() != Some(expected) {
        let mut doc: DocumentMut = content.parse()?;
        doc.remove("namespaces");
        kept = doc.to_string();
    }
    Ok(Some(kept))
}

/// The source ranges of `key`, `item` and everything declared under it.
fn collect_spans(key: &Key, item: &Item, spans: &mut Vec<Range<usize>>) {
    spans.extend(key.span());
    spans.extend(item.span());
    if let Some(table) = item.as_table() {
        for (name, _) in table.iter() {
            if let Some((key, item)) = table.get_key_value(name) {
                collect_spans(key, item, spans);
            }
        }
    }
}

fn write_registry(path: &Path, entries: &IndexMap<String, NamespaceEntry>) -> Result<()> {
    let raw = Registrations {
        namespaces: entries
            .iter()
            .map(|(name, entry)| (name.clone(), entry.into()))
            .collect(),
    };
    let content = toml::to_string(&raw).map_err(|source| {
        jdx_err::Report::diagnostic(FileError::SerializeError {
            path: path.to_path_buf(),
            source,
        })
    })?;
    xx::file::write(path, content).map_err(|e| {
        jdx_err::Report::diagnostic(FileError::WriteError {
            path: path.to_path_buf(),
            details: Some(e.to_string()),
        })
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

#[cfg(test)]
mod tests {
    use super::*;

    fn stripped(content: &str) -> String {
        without_namespaces(content).unwrap().unwrap()
    }

    #[test]
    fn removing_namespaces_moves_no_comment() {
        let content = "# heading

[namespaces.a] # inline
dir = \"/a\"
config = [
  \"one.toml\", # inside
]

# first note

# about b
[namespaces.b]
dir = \"/b\"

# second note

[[other]]
x = 1

# before the last

[namespaces.c]
dir = \"/c\"

# trailing
";
        assert_eq!(
            stripped(content),
            "# heading

# first note

# second note

[[other]]
x = 1

# before the last

# trailing
"
        );
    }

    #[test]
    fn removing_namespaces_handles_every_spelling() {
        for (content, kept) in [
            (
                "namespaces.a.dir = \"/a\"\nkeep = 1 # why\n",
                "keep = 1 # why\n",
            ),
            (
                "namespaces = { a = { dir = \"/a\" } }\nkeep = 1\n",
                "keep = 1\n",
            ),
            (
                "[namespaces]\na = { dir = \"/a\" }\nb.dir = \"/b\"\n\n[keep]\n",
                "[keep]\n",
            ),
            (
                "[keep]\r\n\r\n[namespaces.a]\r\ndir = \"/a\"\r\n",
                "[keep]\r\n\r\n",
            ),
        ] {
            assert_eq!(stripped(content), kept, "{content:?}");
        }
        assert_eq!(without_namespaces("[keep]\n").unwrap(), None);
    }
}
