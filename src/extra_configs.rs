//! External files are associated with a project, never with their storage directory.
use crate::Result;
use crate::env;
use crate::namespace_registry::{Editor, Registrations, combine};
use crate::pitchfork_toml::{NamespaceEntry, current_meta};
use indexmap::IndexMap;
use miette::IntoDiagnostic;
use once_cell::sync::Lazy;
use serde::Serialize;
use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;
use std::time::SystemTime;

#[derive(Clone, Debug, Serialize)]
pub struct Entry {
    pub namespace: String,
    pub dir: PathBuf,
    pub config: Vec<PathBuf>,
    /// Hostname label the registration names for the project, if any.
    pub label: Option<String>,
    /// Whether other directories may serve under the same label.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub shared: bool,
    pub source: &'static str,
}

/// Registered labels and their `shared` flags, by primary checkout and then by
/// the directory they name relative to the checkout root (empty for the root
/// itself).
pub type LabelIndex = std::collections::HashMap<PathBuf, BTreeMap<PathBuf, (String, bool)>>;

#[derive(Default)]
struct Cache {
    initialized: bool,
    /// Identity of the user config and of the namespace registry.
    meta: [Option<(SystemTime, u64)>; 2],
    entries: Vec<Entry>,
    /// Registered labels keyed by the primary checkout they name, built from
    /// `entries` on first use so a hostname lookup never walks the filesystem.
    label_index: Option<(std::time::Instant, LabelIndex)>,
}
static CACHE: Lazy<Mutex<Cache>> = Lazy::new(|| Mutex::new(Cache::default()));

/// Canonicalize existing paths and normalize missing paths for unregistering.
pub fn normalize(path: &Path) -> PathBuf {
    if let Ok(path) = path.canonicalize() {
        return dunce::simplified(&path).to_path_buf();
    }
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        env::CWD.join(path)
    };
    if let (Some(parent), Some(name)) = (absolute.parent(), absolute.file_name())
        && let Ok(parent) = parent.canonicalize()
    {
        return dunce::simplified(&parent).join(name);
    }
    let mut result = PathBuf::new();
    for part in absolute.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                result.pop();
            }
            part => result.push(part.as_os_str()),
        }
    }
    result
}

/// Whether the filesystem positively reports `path` as nonexistent. An I/O
/// error (permissions, a flaky mount) is not "gone": callers delete on this.
pub fn path_is_gone(path: &Path) -> bool {
    matches!(std::fs::exists(path), Ok(false))
}

/// Whether the state file records a running daemon in `namespace`. A
/// namespace with live daemons must keep its registration, or a new project
/// registered under the name would find the old project's running daemons.
pub fn namespace_has_running_daemon(namespace: &str) -> bool {
    crate::state_file::StateFile::read(&*env::PITCHFORK_STATE_FILE)
        .map(|state| {
            state
                .daemons
                .iter()
                .any(|(id, d)| d.pid.is_some() && id.namespace() == namespace)
        })
        // Unknown state: err on the side of keeping the registration.
        .unwrap_or(true)
}

/// Whether the supervisor may still start a process for a daemon that has none
/// right now: between the two processes of a restart, or waiting to retry.
fn is_pending(daemon: &crate::daemon::Daemon) -> bool {
    daemon.status.is_restarting()
        || daemon.status.is_waiting()
        || (daemon.status.is_errored() && daemon.retry_count < daemon.retry.count())
}

/// Whether a daemon in `namespace` has a process or may still be given one.
/// Both come from one read: a restart written between two reads would pass both.
fn namespace_has_live_daemon(namespace: &str) -> bool {
    crate::state_file::StateFile::read(&*env::PITCHFORK_STATE_FILE)
        .map(|state| {
            state.daemons.iter().any(|(id, d)| {
                // A disabled daemon is not retried.
                (d.pid.is_some() || (is_pending(d) && !state.disabled.contains(id)))
                    && id.namespace() == namespace
            })
        })
        .unwrap_or(true)
}

pub fn resolve_path(dir: &Path, path: &str) -> PathBuf {
    let path = env::expand_tilde(path);
    normalize(&if path.is_absolute() {
        path
    } else {
        dir.join(path)
    })
}

fn parse_registrations(content: &str) -> Result<IndexMap<String, NamespaceEntry>> {
    let raw: Registrations = toml::from_str(content).into_diagnostic()?;
    Ok(raw
        .namespaces
        .into_iter()
        .map(|(name, entry)| (name, entry.into()))
        .collect())
}

fn entries_of(namespaces: IndexMap<String, NamespaceEntry>) -> Vec<Entry> {
    namespaces
        .into_iter()
        .filter(|(_, e)| !e.config.is_empty())
        .map(|(namespace, entry)| {
            let dir = normalize(&entry.dir);
            let config = entry
                .config
                .iter()
                .map(|p| resolve_path(&dir, &p.to_string_lossy()))
                .collect();
            Entry {
                namespace,
                dir,
                config,
                label: entry.label,
                shared: entry.shared,
                source: "registry",
            }
        })
        .collect()
}

pub fn entries() -> Vec<Entry> {
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    let paths = [
        &*env::PITCHFORK_NAMESPACE_REGISTRY,
        &*env::PITCHFORK_GLOBAL_CONFIG_USER,
    ];
    let meta = paths.map(|path| current_meta(path));
    if !cache.initialized || cache.meta != meta {
        let mut namespaces = IndexMap::new();
        let mut unreadable = false;
        for path in paths {
            // Read even when there is no metadata: that also means it could not
            // be taken, which must not pass for a missing file.
            let content = match std::fs::read_to_string(path) {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                content => content,
            };
            // Restoring a file's permissions changes neither its modification
            // time nor its size, so a failed read must not be cached.
            unreadable |= content.is_err();
            match content
                .into_diagnostic()
                .and_then(|s| parse_registrations(&s))
            {
                // The registry is read first, so this is the user config
                // when there is anything to combine.
                Ok(found) if path == &*env::PITCHFORK_GLOBAL_CONFIG_USER => {
                    namespaces = combine(found, namespaces);
                }
                Ok(found) => namespaces = found,
                Err(e) => {
                    warn!(
                        "cannot read external configuration registry {}: {e}",
                        path.display()
                    );
                }
            }
        }
        cache.entries = entries_of(namespaces);
        cache.meta = meta;
        cache.initialized = !unreadable;
        cache.label_index = None;
    }
    let mut entries = cache.entries.clone();
    drop(cache);
    if let Some(value) = std::env::var_os("PITCHFORK_CONFIG") {
        let cwd = normalize(&env::CWD);
        let dir = xx::file::find_up_all(
            &cwd,
            &[
                "pitchfork.local.toml",
                "pitchfork.toml",
                ".config/pitchfork.local.toml",
                ".config/pitchfork.toml",
            ],
        )
        .into_iter()
        .next()
        .and_then(|path| {
            let parent = path.parent()?;
            Some(
                if parent.file_name().is_some_and(|name| name == ".config") {
                    parent.parent()?.to_path_buf()
                } else {
                    parent.to_path_buf()
                },
            )
        })
        .unwrap_or_else(|| cwd.clone());
        let config = std::env::split_paths(&value)
            .filter(|p| !p.as_os_str().is_empty())
            .map(|p| resolve_path(&cwd, &p.to_string_lossy()))
            .collect();
        // Avoid calling namespace_for_project_dir here: namespace discovery uses this registry.
        entries.push(Entry {
            namespace: String::new(),
            dir,
            config,
            label: None,
            shared: false,
            source: "env",
        });
    }
    entries
}

pub fn invalidate() {
    *CACHE.lock().unwrap_or_else(|e| e.into_inner()) = Cache::default();
}

pub fn paths_for(cwd: &Path) -> Vec<PathBuf> {
    let cwd = normalize(cwd);
    let mut entries: Vec<_> = entries()
        .into_iter()
        .filter(|e| cwd.starts_with(&e.dir))
        .collect();
    entries.sort_by_key(|e| (e.source == "env", e.dir.components().count()));
    let mut paths = Vec::new();
    for entry in entries {
        for path in entry.config {
            // Last attachment wins, even if it is also in PITCHFORK_CONFIG.
            paths.retain(|p| p != &path);
            paths.push(path);
        }
    }
    paths
}

/// Configuration files registered for this exact project directory.
///
/// Unlike [`paths_for`], this does not include files registered for an
/// ancestor: they belong to that project, not to this one.
pub fn configs_for_dir(dir: &Path) -> Vec<PathBuf> {
    let dir = normalize(dir);
    entries()
        .into_iter()
        .filter(|e| e.dir == dir)
        .flat_map(|e| e.config)
        .collect()
}

pub fn project_dir(path: &Path) -> Option<PathBuf> {
    let path = normalize(path);
    entries()
        .into_iter()
        .rev()
        .find(|e| e.config.contains(&path))
        .map(|e| e.dir)
}

pub fn namespace_for_dir(dir: &Path) -> Option<String> {
    let dir = normalize(dir);
    entries()
        .into_iter()
        .find(|e| e.source == "registry" && e.dir == dir)
        .map(|e| e.namespace)
}

/// How long a built label index answers lookups. Long enough that one hostname
/// pass over every daemon reads the filesystem once, short enough that a moved
/// checkout is picked up without a registry change.
const LABEL_INDEX_TTL: std::time::Duration = std::time::Duration::from_secs(2);

/// The hostname label a registration names for the project whose primary
/// checkout is `primary`.
///
/// A pure lookup in the cached registry. It is what lets a tool register a
/// project under a generated namespace (needed to keep daemon IDs unique) and
/// still get the hostname it advertises.
///
/// A registration made from the primary checkout wins. Failing that, one made
/// from a linked worktree of it counts too: a tool registers the checkout it
/// runs in, which is often a worktree, and the project's hostnames must not
/// change depending on which checkout registered first.
pub fn label_for_checkout(primary: &Path) -> Option<String> {
    registration_for_checkout(primary).map(|(label, _)| label)
}

/// The hostname labels registrations name for subdirectories of the project
/// whose primary checkout is `primary`, keyed by the path below the checkout
/// root. A monorepo registers each of its packages this way.
pub fn labels_below_checkout(primary: &Path) -> BTreeMap<PathBuf, String> {
    with_label_index(|index| {
        index
            .get(&normalize(primary))
            .into_iter()
            .flatten()
            .filter(|(subdir, _)| !subdir.as_os_str().is_empty())
            .map(|(subdir, (label, _))| (subdir.clone(), label.clone()))
            .collect()
    })
}

/// Whether the registration labelling each of these projects, given as a
/// primary checkout and a directory below it, shares `label`.
///
/// Every label and flag comes from one registry snapshot, so edits made while
/// this runs cannot combine grants that never existed together.
pub fn label_is_shared_by_all(projects: &[(&Path, &Path)], label: &str, seen: &LabelIndex) -> bool {
    with_label_index(|index| shared_by_all(index, seen, projects, label))
}

/// Every registered label and its `shared` flag, as they stand now.
pub fn label_snapshot() -> LabelIndex {
    with_label_index(LabelIndex::clone)
}

fn shared_by_all(
    index: &LabelIndex,
    seen: &LabelIndex,
    projects: &[(&Path, &Path)],
    label: &str,
) -> bool {
    index == seen
        && projects.iter().all(|(primary, subdir)| {
            index
                .get(&normalize(primary))
                .and_then(|labels| labels.get(*subdir))
                .is_some_and(|(registered, shared)| {
                    *shared
                        && crate::proxy::hostname::sanitize_label(registered).as_deref()
                            == Some(label)
                })
        })
}

fn registration_for_checkout(primary: &Path) -> Option<(String, bool)> {
    with_label_index(|index| index.get(&normalize(primary))?.get(Path::new("")).cloned())
}

fn with_label_index<T>(read: impl FnOnce(&LabelIndex) -> T) -> T {
    // Refreshes the cache, and drops the index with it, when the registry changed.
    drop(entries());
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    let Cache {
        entries,
        label_index,
        ..
    } = &mut *cache;
    // The index records where Git pointers led, which moving a checkout changes
    // without touching the registry, so it only serves lookups for a moment.
    if label_index
        .as_ref()
        .is_none_or(|(built, _)| built.elapsed() > LABEL_INDEX_TTL)
    {
        *label_index = Some((
            std::time::Instant::now(),
            label_index_of(entries, crate::proxy::hostname::detect_checkout),
        ));
    }
    let (_, index) = label_index.as_ref().expect("the index was just built");
    read(index)
}

/// Every registered label, keyed by the primary checkout and the directory
/// below the checkout root that it names.
///
/// A registration made from the primary itself wins over one made from a linked
/// worktree, and among worktrees the lowest path wins, so the result never
/// depends on registry order.
fn label_index_of(
    entries: &[Entry],
    checkout_of: impl Fn(&Path) -> crate::proxy::hostname::Checkout,
) -> LabelIndex {
    let mut chosen: std::collections::HashMap<(PathBuf, PathBuf), (bool, &Path, &str, bool)> =
        Default::default();
    for entry in entries {
        let Some(label) = entry
            .label
            .as_deref()
            .filter(|_| entry.source == "registry")
        else {
            continue;
        };
        let checkout = checkout_of(&entry.dir);
        // A registration for a subdirectory (a monorepo package, say) names
        // that directory's project, not the repository around it.
        let Ok(subdir) = entry.dir.strip_prefix(checkout.root()) else {
            continue;
        };
        let key = (checkout.primary.clone(), subdir.to_path_buf());
        let candidate = (
            checkout.worktree.is_some(),
            entry.dir.as_path(),
            label,
            entry.shared,
        );
        match chosen.get(&key) {
            Some(best) if (best.0, best.1) <= (candidate.0, candidate.1) => {}
            _ => {
                chosen.insert(key, candidate);
            }
        }
    }
    let mut index = LabelIndex::new();
    for ((primary, subdir), (_, _, label, shared)) in chosen {
        index
            .entry(primary)
            .or_default()
            .insert(subdir, (label.to_string(), shared));
    }
    index
}

/// Whether an entry has neither an attached file nor a project config of its
/// own, as one does after `remove` detaches its last file.
fn names_nothing(entry: &NamespaceEntry) -> bool {
    entry.config.is_empty()
        && [
            "pitchfork.toml",
            "pitchfork.local.toml",
            ".config/pitchfork.toml",
            ".config/pitchfork.local.toml",
        ]
        .iter()
        .all(|name| path_is_gone(&entry.dir.join(name)))
}

/// Mutate under the same locks as the other namespace and slug writers.
///
/// A `label`, with whether it is shared, replaces the one already recorded for
/// the namespace; `None` leaves both alone. Returns whether anything was written.
pub fn add(namespace: &str, dir: &Path, file: &Path, label: Option<(&str, bool)>) -> Result<bool> {
    let mut editor = Editor::open()?;
    let dir = normalize(dir);
    let file = normalize(file);
    // A registration for this namespace whose directory is gone (a deleted
    // scratch project, say) must not block registering it at a new directory.
    // Neither must one that `remove` left naming nothing when it moves up to a
    // parent, as when several subprojects start sharing the namespace.
    let mut replaced_stale = false;
    if let Some(old) = editor.get(namespace)
        && normalize(&old.dir) != dir
        && ((path_is_gone(&old.dir) && !namespace_has_running_daemon(namespace))
            || (normalize(&old.dir).starts_with(&dir)
                && names_nothing(old)
                && !namespace_has_live_daemon(namespace)))
    {
        editor.remove(namespace);
        replaced_stale = true;
    }
    for (name, entry) in editor.entries() {
        if (name == namespace && normalize(&entry.dir) != dir)
            || (name != namespace
                && (entry.config.contains(&file)
                    || (!entry.config.is_empty() && normalize(&entry.dir) == dir)))
        {
            miette::bail!(
                "external configuration conflicts with namespace '{name}' ({})",
                entry.dir.display()
            );
        }
    }
    let entry = editor.entry_or_insert_with(namespace, || NamespaceEntry {
        dir,
        config: Vec::new(),
        label: None,
        shared: false,
    });
    let mut changed = replaced_stale;
    if let Some((label, shared)) = label
        && (entry.label.as_deref() != Some(label) || entry.shared != shared)
    {
        entry.label = Some(label.to_string());
        entry.shared = shared;
        changed = true;
    }
    if !entry.config.contains(&file) {
        entry.config.push(file);
        changed = true;
    }
    if changed {
        editor.save()?;
    }
    Ok(changed)
}

/// Detach `file` from a registration, reporting whether it was attached.
///
/// A registration with no attachment left is not a registration: `entries()`
/// drops it, so it neither names the project's namespace nor its label. The
/// label goes with the last attachment so that it cannot silently come back
/// when the directory is registered again without `--label`.
fn detach_file(entry: &mut NamespaceEntry, file: &Path) -> bool {
    let before = entry.config.len();
    entry.config.retain(|p| p != file);
    let detached = before != entry.config.len();
    if detached && entry.config.is_empty() {
        entry.label = None;
        entry.shared = false;
    }
    detached
}

pub fn remove(file: &Path) -> Result<Option<String>> {
    if !env::PITCHFORK_GLOBAL_CONFIG_USER.exists() && !env::PITCHFORK_NAMESPACE_REGISTRY.exists() {
        return Ok(None);
    }
    let mut editor = Editor::open()?;
    let file = normalize(file);
    let mut removed = None;
    for (name, entry) in editor.all_mut() {
        if detach_file(entry, &file) {
            removed = Some(name.clone());
        }
    }
    if removed.is_some() {
        editor.save()?;
    }
    Ok(removed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pitchfork_toml::NamespaceEntryRaw;
    #[test]
    fn a_daemon_between_processes_is_pending() {
        use crate::daemon_status::DaemonStatus;
        let daemon = |status, retry_count| crate::daemon::Daemon {
            status,
            retry: crate::config_types::Retry(2),
            retry_count,
            ..Default::default()
        };
        assert!(is_pending(&daemon(DaemonStatus::Restarting, 0)));
        assert!(is_pending(&daemon(DaemonStatus::Errored(1), 1)));
        assert!(!is_pending(&daemon(DaemonStatus::Errored(1), 2)));
        assert!(!is_pending(&daemon(DaemonStatus::Stopped, 0)));
    }
    #[test]
    fn registry_paths_are_relative_to_project_and_old_entries_are_compatible() {
        let tmp = tempfile::tempdir().unwrap();
        let root = normalize(tmp.path());
        let project = root.join("project");
        let external = root.join("state/app.toml");
        let project_str = project.to_string_lossy().into_owned();
        let external_str = external.to_string_lossy().into_owned();
        let doc = toml::toml! {
            [namespaces.old]
            dir = "/old"
            [namespaces.app]
            dir = (project_str)
            config = ["generated.toml", (external_str)]
        };
        let entries = entries_of(parse_registrations(&toml::to_string(&doc).unwrap()).unwrap());
        assert_eq!(entries.len(), 1);
        assert_eq!(
            entries[0].config,
            vec![
                normalize(&project.join("generated.toml")),
                normalize(&external)
            ]
        );
        let raw = NamespaceEntryRaw {
            dir: "/old".into(),
            config: vec![],
            label: None,
            shared: false,
        };
        let text = toml::to_string(&raw).unwrap();
        assert!(!text.contains("config"));
        assert!(!text.contains("label"));
        assert_eq!(entries[0].label, None);
    }

    /// The label lives exactly as long as the registration: it survives while
    /// any attachment remains and goes with the last one.
    #[test]
    fn detach_file_drops_label_with_last_attachment() {
        let a = PathBuf::from("/gen/a.toml");
        let b = PathBuf::from("/gen/b.toml");
        let mut entry = NamespaceEntry {
            dir: PathBuf::from("/shop"),
            config: vec![a.clone(), b.clone()],
            label: Some("shop".into()),
            shared: false,
        };
        assert!(!detach_file(&mut entry, Path::new("/gen/none.toml")));
        assert_eq!(entry.label.as_deref(), Some("shop"));
        assert!(detach_file(&mut entry, &a));
        assert_eq!(entry.config, vec![b.clone()]);
        assert_eq!(entry.label.as_deref(), Some("shop"));
        assert!(detach_file(&mut entry, &b));
        assert!(entry.config.is_empty());
        assert_eq!(entry.label, None);
        // Removing again is a no-op and cannot resurrect anything.
        assert!(!detach_file(&mut entry, &b));
    }

    #[test]
    fn registry_label_parses_and_round_trips() {
        let doc = "[namespaces.shop-528f92b13a6784f0]\ndir = \"/shop\"\n\
                   config = [\"/gen/pitchfork.toml\"]\nlabel = \"shop\"\n";
        let entries = entries_of(parse_registrations(doc).unwrap());
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].namespace, "shop-528f92b13a6784f0");
        assert_eq!(entries[0].label.as_deref(), Some("shop"));
        let raw: Registrations = toml::from_str(doc).unwrap();
        let again = toml::to_string(&raw.namespaces["shop-528f92b13a6784f0"]).unwrap();
        assert!(again.contains("label = \"shop\""), "{again}");
    }

    fn labelled(dir: &Path, label: Option<&str>) -> Entry {
        Entry {
            namespace: format!("ns-{}", dir.display()),
            dir: normalize(dir),
            config: vec![],
            label: label.map(String::from),
            shared: false,
            source: "registry",
        }
    }

    /// A real primary checkout with linked worktrees named `names`, so the Git
    /// pointer files that `detect_checkout` follows are what the tests use.
    fn repo_with_worktrees(names: &[&str]) -> (tempfile::TempDir, PathBuf, Vec<PathBuf>) {
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("shop");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        let worktrees = names
            .iter()
            .map(|name| {
                let admin = repo.join(".git/worktrees").join(name);
                std::fs::create_dir_all(&admin).unwrap();
                let wt = temp.path().join(name);
                std::fs::create_dir_all(&wt).unwrap();
                std::fs::write(wt.join(".git"), format!("gitdir: {}\n", admin.display())).unwrap();
                wt
            })
            .collect();
        (temp, repo, worktrees)
    }

    fn pick(entries: &[Entry], primary: &Path) -> Option<String> {
        label_index_of(entries, crate::proxy::hostname::detect_checkout)
            .get(&normalize(primary))
            .and_then(|labels| labels.get(Path::new("")))
            .map(|(label, _)| label.clone())
    }

    #[test]
    fn label_registered_from_a_linked_worktree_names_the_project() {
        let (temp, repo, worktrees) = repo_with_worktrees(&["feature"]);
        let entries = vec![labelled(&worktrees[0], Some("shop-web"))];
        assert_eq!(pick(&entries, &repo).as_deref(), Some("shop-web"));
        // Another project is not claimed by it.
        let other = temp.path().join("other");
        std::fs::create_dir_all(other.join(".git")).unwrap();
        assert_eq!(pick(&entries, &other), None);
    }

    #[test]
    fn primary_checkout_label_beats_a_worktree_label() {
        let (_temp, repo, worktrees) = repo_with_worktrees(&["feature"]);
        let entries = vec![
            labelled(&worktrees[0], Some("from-worktree")),
            labelled(&repo, Some("from-primary")),
        ];
        assert_eq!(pick(&entries, &repo).as_deref(), Some("from-primary"));
    }

    #[test]
    fn worktree_labels_are_chosen_independently_of_registry_order() {
        let (_temp, repo, worktrees) = repo_with_worktrees(&["a", "b"]);
        let a = labelled(&worktrees[0], Some("label-a"));
        let b = labelled(&worktrees[1], Some("label-b"));
        for entries in [vec![a.clone(), b.clone()], vec![b, a]] {
            assert_eq!(pick(&entries, &repo).as_deref(), Some("label-a"));
        }
    }

    #[test]
    fn a_label_registered_for_a_subdirectory_does_not_name_the_repository() {
        let (_temp, repo, worktrees) = repo_with_worktrees(&["feature"]);
        let package = repo.join("packages/web");
        let wt_package = worktrees[0].join("packages/web");
        std::fs::create_dir_all(&package).unwrap();
        std::fs::create_dir_all(&wt_package).unwrap();
        let entries = vec![
            labelled(&package, Some("web-package")),
            labelled(&wt_package, Some("web-package-wt")),
        ];
        assert_eq!(pick(&entries, &repo), None);
        // It names the package, preferring the primary checkout's spelling.
        let index = label_index_of(&entries, crate::proxy::hostname::detect_checkout);
        assert_eq!(
            index[&normalize(&repo)],
            BTreeMap::from([(
                PathBuf::from("packages/web"),
                ("web-package".to_string(), false)
            )])
        );
    }

    #[test]
    fn sharing_follows_the_registration_that_names_the_label() {
        let (_temp, repo, worktrees) = repo_with_worktrees(&["a"]);
        let shared = |dir: &Path| Entry {
            shared: true,
            ..labelled(dir, Some("billing"))
        };
        let index = |entries: &[Entry]| {
            label_index_of(entries, crate::proxy::hostname::detect_checkout)
                .remove(&normalize(&repo))
                .and_then(|mut labels| labels.remove(Path::new("")))
        };
        assert_eq!(
            index(&[shared(&worktrees[0])]),
            Some(("billing".to_string(), true))
        );
        assert_eq!(
            index(&[shared(&worktrees[0]), labelled(&repo, Some("billing"))]),
            Some(("billing".to_string(), false))
        );
    }

    #[test]
    fn unlabelled_registrations_name_nothing() {
        let (_temp, repo, worktrees) = repo_with_worktrees(&["feature"]);
        let entries = vec![labelled(&worktrees[0], None)];
        assert_eq!(pick(&entries, &repo), None);
    }

    #[test]
    fn shared_label_needs_the_registry_the_claimants_came_from() {
        let entry = |shared| BTreeMap::from([(PathBuf::new(), ("billing".to_string(), shared))]);
        let api = normalize(Path::new("/a"));
        let web = normalize(Path::new("/b"));
        let seen = LabelIndex::from([(api.clone(), entry(true)), (web.clone(), entry(true))]);
        let primaries = [
            (api.as_path(), Path::new("")),
            (web.as_path(), Path::new("")),
        ];
        assert!(shared_by_all(&seen, &seen, &primaries, "billing"));

        // A claimant that joined since may not be among `primaries`.
        let mut now = seen.clone();
        now.insert(normalize(Path::new("/c")), entry(false));
        assert!(!shared_by_all(&now, &seen, &primaries, "billing"));
    }
}
