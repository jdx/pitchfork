//! Automatic hostnames for daemons.
//!
//! Every daemon that configures a `port` gets a hostname derived from where its
//! configuration lives, resolved right to left against a registry of projects:
//!
//! ```text
//! <daemon>.<worktree>.<project>.<tld>   daemon in a linked git worktree
//! <daemon>.<project>.<tld>              daemon in the primary checkout
//! <worktree>.<project>.<tld>            stack page (not a daemon)
//! <project>.<tld>                       project page (not a daemon)
//! ```
//!
//! Daemons can share a daemon label when each names a `proxy_path`: the longest
//! one that matches the request's path takes it.
//!
//! Labels are DNS-safe lowercase. The project label is the label its
//! registration names (`pitchfork config add --label`), else the namespace's
//! project name when the project declares one explicitly, otherwise the
//! directory name of the primary checkout. The worktree label is the linked worktree's
//! directory name unless the config sets `worktree_label`.

use crate::config_types::ProxyConfig;
use crate::daemon_id::DaemonId;
use crate::pitchfork_toml::{PitchforkToml, PitchforkTomlDaemon};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// Maximum length of a single DNS label (RFC 1035).
const MAX_LABEL_LEN: usize = 63;

/// Maximum length of a full host name (RFC 1035), which the labels share with
/// the configured TLD.
pub(crate) const MAX_HOSTNAME_LEN: usize = 253;

/// The `proxy` value that serves a daemon at its checkout's own address. It is
/// also its key in [`CheckoutHosts::daemons`]; no sanitized label can be `@`.
pub const APEX_LABEL: &str = "@";

/// Whether a hostname's labels still leave room for the configured TLD.
///
/// Three maximum-length labels plus a long `proxy.tld` can exceed what DNS
/// accepts, and a name nothing can resolve is worse than no name at all. Every
/// surface asks this — generation, listing and routing — so they agree on
/// whether such a hostname exists.
pub fn hostname_fits(host: &str) -> bool {
    let s = crate::settings::settings();
    let (host, _) = split_route(host);
    host.len() + 1 + crate::proxy::effective_tld(&s).len() <= MAX_HOSTNAME_LEN
}

/// Split a route into its host part and its path, which is empty when the route
/// takes every path.
///
/// A route is a hostname or daemon label followed by an optional `proxy_path`:
/// `web.shop/api`, `web/api`. Neither a hostname nor a label contains a `/`.
pub fn split_route(route: &str) -> (&str, &str) {
    route.split_at(route.find('/').unwrap_or(route.len()))
}

/// Whether a `proxy_path` covers a request path, matching whole segments:
/// `/api` covers `/api` and `/api/users`, not `/api-v2`. An empty one covers
/// everything.
fn path_covers(prefix: &str, path: &str) -> bool {
    path.strip_prefix(prefix)
        .is_some_and(|rest| prefix.is_empty() || rest.is_empty() || rest.starts_with('/'))
}

/// Convert an arbitrary name into a DNS-safe lowercase label.
///
/// ASCII letters are lowercased, digits are kept, and every other character
/// becomes `-`. Runs of `-` collapse, leading and trailing `-` are trimmed and
/// the result is truncated to 63 characters. Returns `None` when nothing
/// usable is left, in which case the caller has no hostname to offer.
pub fn sanitize_label(input: &str) -> Option<String> {
    let mut out = String::with_capacity(input.len());
    for c in input.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else if !out.ends_with('-') {
            out.push('-');
        }
    }
    let trimmed = out.trim_matches('-');
    let trimmed = if trimmed.len() > MAX_LABEL_LEN {
        trimmed[..MAX_LABEL_LEN].trim_end_matches('-')
    } else {
        trimmed
    };
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

// ─── checkout detection ──────────────────────────────────────────────────────

/// Where a directory sits in a git repository.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Checkout {
    /// The primary checkout: the parent of the git common directory.
    pub primary: PathBuf,
    /// The linked worktree's own root, when the directory is inside one.
    pub worktree: Option<PathBuf>,
}

impl Checkout {
    /// The root of the checkout the directory belongs to.
    pub fn root(&self) -> &Path {
        self.worktree.as_deref().unwrap_or(&self.primary)
    }
}

/// Parse the `gitdir:` pointer of a linked worktree's `.git` file.
///
/// Returns the linked worktree's administrative directory
/// (`<common>/worktrees/<name>`), resolved against `dir` when relative.
fn parse_gitdir_pointer(dir: &Path, content: &str) -> Option<PathBuf> {
    let target = content
        .lines()
        .find_map(|line| line.trim().strip_prefix("gitdir:"))?
        .trim();
    if target.is_empty() {
        return None;
    }
    let path = PathBuf::from(target);
    let path = if path.is_absolute() {
        path
    } else {
        dir.join(path)
    };
    Some(normalize(&path))
}

/// Resolve `..` and `.` components without touching the filesystem, so the
/// result is stable for directories git has already removed.
fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                out.pop();
            }
            part => out.push(part.as_os_str()),
        }
    }
    out
}

/// Canonicalize as much of a path as exists, keeping the rest as written.
///
/// Every checkout path pitchfork compares goes through here, so the same
/// directory has one spelling no matter how it was reached: through a symlink,
/// as `/var` instead of `/private/var` on macOS, or with the `\\?\` prefix
/// Windows adds. A leaf that no longer exists — a deleted working directory, a
/// dangling symlink — still resolves against its nearest surviving ancestor, so
/// a daemon whose directory disappeared keeps the checkout it started in.
fn canonicalize_best_effort(path: &Path) -> PathBuf {
    let path = normalize(path);
    let mut suffix: Vec<std::ffi::OsString> = Vec::new();
    let mut current = path.as_path();
    loop {
        if let Ok(resolved) = current.canonicalize() {
            let mut out = dunce::simplified(&resolved).to_path_buf();
            for part in suffix.iter().rev() {
                out.push(part);
            }
            return out;
        }
        let Some(parent) = current.parent() else {
            return path;
        };
        match current.file_name() {
            Some(name) => suffix.push(name.to_os_string()),
            // A path with no file name (a bare root) cannot be walked further.
            None => return path,
        }
        current = parent;
    }
}

/// Split `<common>/worktrees/<name>` into the primary checkout directory.
///
/// The common directory is the parent of `worktrees/`, and the primary
/// checkout is its parent. Anything else (a submodule's `.git/modules/...`
/// pointer, for instance) is not a linked worktree.
fn primary_from_worktree_gitdir(gitdir: &Path) -> Option<PathBuf> {
    let worktrees_dir = gitdir.parent()?;
    if worktrees_dir.file_name()? != "worktrees" {
        return None;
    }
    let common = worktrees_dir.parent()?;
    // A bare repository has no primary checkout: its common directory is the
    // repository itself (`repo.git`), not a `.git` inside a working tree.
    // Treating its parent as the project would group every bare repository in
    // that directory under one label, so such a worktree stands on its own.
    if common.file_name()? != ".git" {
        return None;
    }
    // The pointer is whatever git wrote, so it needs the same resolution as a
    // path the caller supplied before it can be compared with one.
    common.parent().map(canonicalize_best_effort)
}

/// The root of the checkout a directory belongs to, canonicalized.
///
/// Used to attribute a running daemon to one checkout. Comparing paths
/// lexically would put a worktree nested inside its primary checkout (say
/// `.worktrees/feature`) in the primary, and would miss a daemon whose
/// directory reaches the same place through a symlink.
pub fn checkout_root_of(dir: &Path) -> PathBuf {
    let checkout = detect_checkout(dir);
    checkout.root().to_path_buf()
}

/// How widely a daemon ID is declared, as one checkout's route sees it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdUse {
    /// One directory declares it.
    Unique,
    /// Several directories do, at most one of them in the route's checkout.
    Shared,
    /// Several directories of the route's checkout do.
    SharedInCheckout,
}

/// Whether a daemon's state record is the copy a hostname route names.
///
/// `checkout` is the route's checkout root and `config_dir` the project
/// directory that declares the daemon there; `id_use` says how many readable
/// directories declare the ID. The record is placed by the directory
/// that declared it (`watch_base_dir`) when that lies inside a git checkout,
/// otherwise by its working directory: an older record has no declaring
/// directory, and a config above every checkout says nothing about which one
/// runs the daemon.
///
/// - In the route's checkout, a declaring directory must also be the route's
///   project directory, since two subdirectories can declare one ID. A record
///   with no declaring directory is refused when two of them do.
/// - A declaring directory in any other checkout, of this project or another,
///   refuses the record. That checkout's config may have become unreadable,
///   and so no longer count as declaring the ID, while its copy still runs.
/// - Placed by its working directory, a record in another checkout is refused
///   when the ID is shared or that checkout belongs to the same project. A
///   daemon whose explicit `dir` lies outside the project is served when the
///   ID is not shared.
pub fn record_serves_route(
    declaring_dir: Option<&Path>,
    working_dir: Option<&Path>,
    checkout: &Path,
    config_dir: &Path,
    id_use: IdUse,
) -> bool {
    let shared = id_use != IdUse::Unique;
    let declaring = declaring_dir.filter(|d| is_in_git_checkout(d));
    let Some(placed) = declaring.or(working_dir) else {
        return !shared;
    };
    let running = detect_checkout(placed);
    if running.root() == checkout {
        if let Some(declaring) = declaring {
            let declaring = canonicalize_best_effort(declaring);
            let route = canonicalize_best_effort(config_dir);
            if let (Ok(a), Ok(b)) = (
                declaring.strip_prefix(checkout),
                route.strip_prefix(checkout),
            ) {
                return a == b;
            }
        }
        return id_use != IdUse::SharedInCheckout;
    }
    if declaring.is_some() {
        return false;
    }
    !shared && running.primary != detect_checkout(checkout).primary
}

/// Whether the config file `definition` describes the daemon of a hostname
/// routed to the project directory `dir`: it belongs to that directory or one
/// above it, without crossing into another git checkout.
pub fn definition_serves_dir(definition: &Path, dir: &Path) -> bool {
    let Some(found) = crate::pitchfork_toml::project_dir_for_config(definition) else {
        return false;
    };
    let dir = canonicalize_best_effort(dir);
    let found = canonicalize_best_effort(&found);
    dir.starts_with(&found)
        && (!is_in_git_checkout(&found) || checkout_root_of(&found) == checkout_root_of(&dir))
}

/// Why a running record that [`record_serves_route`] refused cannot answer
/// `host`, for the proxy's error page.
///
/// Names the directory the record was placed by: the config that declared it
/// when that is inside a git checkout, otherwise its working directory.
pub fn other_copy_message(
    host: &str,
    declaring_dir: Option<&Path>,
    working_dir: Option<&Path>,
    checkout: &Path,
    config_dir: &Path,
    namespace: &str,
    daemon: &str,
) -> String {
    let id = format!("{namespace}/{daemon}");
    let Some(declaring) = declaring_dir.filter(|d| is_in_git_checkout(d)) else {
        let running = working_dir.map_or_else(
            || "an unknown directory".to_string(),
            |p| p.display().to_string(),
        );
        if working_dir.is_some_and(|d| checkout_root_of(d) == checkout) {
            return format!(
                "'{host}' routes to '{id}' as declared in {}, but the running copy does not say \
                 which directory declared it.\n\
                 Several directories of this checkout declare '{id}'. Stop the running daemon and \
                 start it again.",
                config_dir.display(),
            );
        }
        return format!(
            "'{host}' belongs to the checkout at {}, but daemon '{id}' is running from \
             {running}.\n\
             These checkouts share the namespace '{namespace}', so pitchfork cannot run both \
             copies at once.\n\
             Give each checkout its own top-level `namespace`, or stop the other one first.",
            checkout.display(),
        );
    };
    if checkout_root_of(declaring) == checkout {
        return format!(
            "'{host}' routes to '{id}' as declared in {}, but the running copy was declared in \
             {}.\n\
             Both directories of this checkout declare '{id}', so pitchfork cannot run both \
             copies at once.\n\
             Rename one of the daemons or give one directory its own `namespace`, or stop the \
             running one first.",
            config_dir.display(),
            declaring.display(),
        );
    }
    format!(
        "'{host}' belongs to the checkout at {}, but the running daemon '{id}' was declared in \
         {}.\n\
         These checkouts share the namespace '{namespace}', so pitchfork cannot run both copies \
         at once.\n\
         Give each checkout its own top-level `namespace`, or stop the other one first.",
        checkout.display(),
        declaring.display(),
    )
}

/// Whether `dir` is inside a git checkout, rather than outside every one.
fn is_in_git_checkout(dir: &Path) -> bool {
    detect_checkout(dir).root().join(".git").exists()
}

/// Locate the checkout containing `dir` by walking up to the nearest `.git`.
///
/// A `.git` directory marks the primary checkout. A `.git` file whose
/// `gitdir:` points into `<common>/worktrees/<name>` marks a linked worktree,
/// whose primary checkout is the parent of the common directory. When no
/// `.git` is found the directory is treated as its own primary checkout, so
/// projects that are not git repositories still get a hostname.
pub fn detect_checkout(dir: &Path) -> Checkout {
    let start = canonicalize_best_effort(dir);
    for current in start.ancestors() {
        let git = current.join(".git");
        if git.is_dir() {
            return Checkout {
                primary: current.to_path_buf(),
                worktree: None,
            };
        }
        if git.is_file() {
            let primary = std::fs::read_to_string(&git)
                .ok()
                .and_then(|content| parse_gitdir_pointer(current, &content))
                .and_then(|gitdir| primary_from_worktree_gitdir(&gitdir));
            return match primary {
                Some(primary) if primary != current => Checkout {
                    primary,
                    worktree: Some(current.to_path_buf()),
                },
                // A `.git` file that is not a linked worktree pointer (a
                // submodule, say) still marks the root of its own checkout.
                _ => Checkout {
                    primary: current.to_path_buf(),
                    worktree: None,
                },
            };
        }
    }
    Checkout {
        primary: start,
        worktree: None,
    }
}

// ─── labels ──────────────────────────────────────────────────────────────────

/// Check that a label a registration names is usable as written.
///
/// The label is used verbatim, so it must already be what [`sanitize_label`]
/// would produce, and `<label>.<tld>` (the project page) must fit the DNS
/// limit. Returns a message saying what to change otherwise.
pub fn validate_registered_label(label: &str) -> Result<(), String> {
    let Some(clean) = sanitize_label(label) else {
        return Err(format!(
            "label '{label}' has no usable characters; use lowercase letters, digits and hyphens"
        ));
    };
    if label.len() > MAX_LABEL_LEN {
        return Err(format!(
            "label '{label}' is {} characters; a hostname label is limited to {MAX_LABEL_LEN}",
            label.len()
        ));
    }
    if clean != label {
        return Err(format!(
            "label '{label}' is not a valid hostname label; use lowercase letters, digits and \
             single hyphens between them (for example '{clean}')"
        ));
    }
    if !hostname_fits(label) {
        return Err(format!(
            "label '{label}' plus the configured proxy.tld is over the {MAX_HOSTNAME_LEN}-byte DNS limit"
        ));
    }
    Ok(())
}

/// The project label for a primary checkout.
///
/// A registration that names a label (`pitchfork config add --label`) wins:
/// a tool that registers under a generated namespace, kept only to make daemon
/// IDs unique, says here what the hostname should be. Otherwise a project
/// registered or configured with an explicit namespace uses that name, and
/// failing that the directory name of the primary checkout is used.
pub fn project_label(primary: &Path) -> Option<String> {
    let registered = crate::extra_configs::label_for_checkout(primary);
    let explicit = PitchforkToml::project_namespace_override(primary)
        .ok()
        .flatten()
        .or_else(|| crate::extra_configs::namespace_for_dir(primary));
    pick_project_label(primary, registered.as_deref(), explicit.as_deref())
}

/// The label a registration names for a primary checkout, when it is usable.
///
/// This is the part of [`project_label`] that a `--label` registration
/// controls, as opposed to a namespace or a directory name.
fn registered_project_label(primary: &Path) -> Option<String> {
    crate::extra_configs::label_for_checkout(primary).and_then(|l| sanitize_label(&l))
}

/// Whether every one of these projects' registrations lets other directories
/// serve under `label` too (`--label <label> --shared`).
///
/// `seen` is the registry as it was when the claimants were collected: if it
/// has changed since, one of them may be missing, so nothing is shared.
fn all_share_project_label<'a>(
    projects: impl Iterator<Item = &'a ProjectRoot>,
    label: &str,
    seen: &crate::extra_configs::LabelIndex,
) -> bool {
    let projects: Vec<(&Path, &Path)> = projects
        .map(|p| (p.primary.as_path(), p.subdir.as_path()))
        .collect();
    crate::extra_configs::label_is_shared_by_all(&projects, label, seen)
}

/// The label a registration names for this project directory: a checkout, or a
/// subdirectory of one.
fn registered_label_at(dir: &Path) -> Option<String> {
    let checkout = detect_checkout(dir);
    match canonicalize_best_effort(dir).strip_prefix(checkout.root()) {
        Ok(subdir) if !subdir.as_os_str().is_empty() => {
            crate::extra_configs::labels_below_checkout(&checkout.primary).remove(subdir)
        }
        _ => registered_project_label(&checkout.primary),
    }
}

/// The precedence behind [`project_label`], separated from the lookups.
///
/// A registered label that sanitizes to nothing (a hand-edited registry) is
/// ignored rather than hiding the project.
fn pick_project_label(
    primary: &Path,
    registered: Option<&str>,
    explicit_namespace: Option<&str>,
) -> Option<String> {
    if let Some(label) = registered.and_then(sanitize_label) {
        return Some(label);
    }
    match explicit_namespace {
        Some(ns) => sanitize_label(ns),
        None => sanitize_label(&primary.file_name()?.to_string_lossy()),
    }
}

/// The worktree label for a linked worktree directory.
///
/// Defaults to the directory name, overridden by the `worktree_label` key in
/// that worktree's own configuration files. The key is a Tera template
/// rendered against the worktree's location, so one committed rule such as
/// `{{ worktree.parent }}` gives every worktree its own label. A template
/// that fails to render leaves the worktree without a label (and unrouted)
/// rather than quietly falling back to a hostname the user did not ask for.
///
/// A project configured in a subdirectory keeps the key in that
/// subdirectory's config, so the known subdirectories in `nested` (relative to
/// the worktree root, in order) are read after the root's own configuration.
pub fn worktree_label(worktree: &Path, nested: &[PathBuf]) -> Option<String> {
    let configured = configured_label(worktree, nested, PitchforkToml::project_worktree_label);
    if let Some(label) = configured {
        return render_label("worktree_label", &label, worktree);
    }
    sanitize_label(&worktree.file_name()?.to_string_lossy())
}

/// The label the primary checkout takes, when its config sets `primary_label`.
///
/// Read and rendered like [`worktree_label`], but opt-in: without the key, or
/// when it yields no usable label, the primary checkout has none.
pub fn primary_label(primary: &Path, nested: &[PathBuf]) -> Option<String> {
    let label = configured_label(primary, nested, PitchforkToml::project_primary_label)?;
    render_label("primary_label", &label, primary)
}

/// A label key as the checkout root sets it, else the first known subdirectory.
fn configured_label(
    root: &Path,
    nested: &[PathBuf],
    read: fn(&Path) -> Option<String>,
) -> Option<String> {
    read(root).or_else(|| nested.iter().find_map(|rel| read(&root.join(rel))))
}

fn render_label(key: &str, template: &str, checkout: &Path) -> Option<String> {
    match crate::template::render_worktree_label(template, checkout) {
        Ok(rendered) => sanitize_label(&rendered),
        Err(e) => {
            log::warn!("{}: cannot render {key}: {e}", checkout.display());
            None
        }
    }
}

/// The daemon label for a daemon config: its name, or the `proxy` override.
pub fn daemon_label(name: &str, proxy: Option<&ProxyConfig>) -> Option<String> {
    if proxy.is_some_and(ProxyConfig::is_disabled) {
        return None;
    }
    match proxy.and_then(ProxyConfig::label) {
        Some(label) if label.trim() == APEX_LABEL => Some(APEX_LABEL.to_string()),
        Some(label) => sanitize_label(label),
        None => sanitize_label(name),
    }
}

/// The route a daemon takes within its checkout: its label, followed by its
/// `proxy_path` when it has one. The key of [`CheckoutHosts::daemons`].
fn daemon_route(name: &str, config: &PitchforkTomlDaemon) -> Option<String> {
    let label = daemon_label(name, config.proxy.as_ref())?;
    Some(format!(
        "{label}{}",
        config.effective_proxy_path().unwrap_or_default()
    ))
}

/// Join hostname labels left to right, omitting the worktree when absent. A
/// path on the daemon's route stays at the end.
fn join_labels(daemon: &str, checkout: Option<&str>, project: &str) -> String {
    let (daemon, path) = split_route(daemon);
    let suffix = match checkout {
        Some(label) => format!("{label}.{project}"),
        None => project.to_string(),
    };
    if daemon == APEX_LABEL {
        format!("{suffix}{path}")
    } else {
        format!("{daemon}.{suffix}{path}")
    }
}

/// The automatic hostname (without TLD) for a daemon, e.g. `api.fix-1.myproj`,
/// followed by its `proxy_path` when it has one (see [`split_route`]).
///
/// Every label is checked against the same project the proxy routes with, so a
/// label the proxy refuses as ambiguous is never advertised as a URL. Returns
/// `None` when the daemon configures no port, opted out with `proxy = false`,
/// no label could be derived, or any of its labels collides with another
/// daemon, worktree or project.
pub fn auto_host_for_daemon(id: &DaemonId, config: &PitchforkTomlDaemon) -> Option<String> {
    config.port.as_ref()?;
    let daemon = daemon_route(id.name(), config)?;
    let path = config.path.as_deref()?;
    // A daemon declared in a global config belongs to no project, and the
    // config's own directory is not one: it would put daemons under a label
    // like `pitchfork`. Those daemons are reachable through a legacy slug.
    if crate::pitchfork_toml::is_global_config(path) {
        return None;
    }
    let base = crate::pitchfork_toml::project_dir_for_config(path)?;
    let checkout = detect_checkout(&base);
    let below_root = canonicalize_best_effort(&base)
        .strip_prefix(checkout.root())
        .map(Path::to_path_buf)
        .unwrap_or_default();

    let seen = crate::extra_configs::label_snapshot();
    // The daemon's own directory counts as known, as its checkout does.
    let mut candidates = candidate_dirs();
    candidates.push(base);
    let projects = known_projects(&candidates);
    // The closest project at or above the daemon's directory declares it.
    let root = projects
        .iter()
        .filter(|p| p.primary == checkout.primary && below_root.starts_with(&p.subdir))
        .max_by_key(|p| p.subdir.components().count())?;
    let claimants: Vec<&ProjectRoot> = projects.iter().filter(|p| p.label == root.label).collect();
    let mut members = vec![root.clone()];
    if claimants.len() > 1 {
        if all_share_project_label(claimants.iter().copied(), &root.label, &seen) {
            members = claimants.into_iter().cloned().collect();
        } else {
            // A project with no daemon to route claims nothing, unless it is
            // registered as shared, as in `HostRegistry::from_dirs`.
            let mut active = 0;
            let sharing: Vec<&ProjectRoot> = claimants
                .into_iter()
                .filter(|p| {
                    let routes = project_hosts_for(std::slice::from_ref(*p)).has_daemons();
                    active += usize::from(routes);
                    routes || all_share_project_label(std::iter::once(*p), &root.label, &seen)
                })
                .collect();
            if sharing.len() > 1
                && all_share_project_label(sharing.iter().copied(), &root.label, &seen)
            {
                // The daemon's own project can be one left out. Another member
                // may declare the same ID, and its URL is not this daemon's.
                if !sharing.contains(&root) {
                    return None;
                }
                members = sharing.into_iter().cloned().collect();
            } else if active > 1 {
                // A label two projects claim routes to neither, so neither
                // advertises it.
                return None;
            }
        }
    }
    let project = project_hosts_for(&members);
    let (hosts, worktree) = match &checkout.worktree {
        Some(dir) => {
            // A worktree missing from the project either collided with another
            // worktree's label or failed to load; either way it is not routed.
            let label = worktree_label(dir, &root.configured())?;
            (project.worktrees.get(&label)?, Some(label))
        }
        None => (&project.primary, project.primary_label.clone()),
    };
    if !routes_label_to(hosts, &daemon, id, checkout.root()) {
        return None;
    }

    let host = join_labels(&daemon, worktree.as_deref(), &root.label);
    if !hostname_fits(&host) {
        log::warn!(
            "'{host}' plus the configured proxy.tld is over the {MAX_HOSTNAME_LEN}-byte DNS \
             limit, so no hostname is assigned. Shorten the project, worktree or daemon name, \
             or use a shorter proxy.tld."
        );
        return None;
    }
    Some(host)
}

/// Whether a checkout routes `label` to this daemon, rather than to nothing or
/// to another one.
///
/// `root` is the daemon's checkout: in a shared project, another directory can
/// declare the same ID and hold the label.
///
/// The namespace counts as well as the name: a project nested in a monorepo
/// shares the repository's checkout, where the root's `api` keeps its label,
/// so the nested `frontend/api` must not take `repo/api`'s URL.
fn routes_label_to(hosts: &CheckoutHosts, label: &str, id: &DaemonId, root: &Path) -> bool {
    hosts.daemons.get(label).is_some_and(|d| {
        d.namespace == id.namespace() && d.name == id.name() && d.checkout_dir == root
    })
}

/// The hostname to advertise for a daemon: a legacy `[slugs]` entry when one
/// exists, otherwise the automatic hostname.
///
/// An automatic hostname carries the daemon's `proxy_path`, which
/// [`crate::proxy::build_proxy_url`] puts in the URL and [`split_route`] takes
/// off. A slug sends its whole hostname to one daemon, so it has none.
///
/// Legacy slugs win because the proxy resolves them first, so this never
/// advertises an address that routes somewhere else.
pub fn host_for_daemon(
    id: &DaemonId,
    config: Option<&PitchforkTomlDaemon>,
    global_slugs: &indexmap::IndexMap<String, crate::pitchfork_toml::SlugEntry>,
) -> Option<String> {
    // Slugs are registered without a length check, and one too long for the
    // configured TLD is a name the proxy will not route, so it is not offered
    // as a URL either.
    if let Some(slug) = PitchforkToml::find_slug_for_daemon_in_registry(id, global_slugs) {
        if hostname_fits(&slug) {
            return Some(slug);
        }
        log::warn!(
            "Slug '{slug}' plus the configured proxy.tld is over the \
             {MAX_HOSTNAME_LEN}-byte DNS limit, so it is not advertised for {id}."
        );
    }
    auto_host_for_daemon(id, config?)
}

// ─── registry ────────────────────────────────────────────────────────────────

/// One directory's declaration of a daemon ID.
#[derive(Debug, Clone)]
pub struct Declaration {
    pub namespace: String,
    pub name: String,
    /// Root of the checkout the directory is in.
    pub checkout: PathBuf,
    /// The directory that declares the daemon.
    pub dir: PathBuf,
}

/// One checkout of a project and the daemons reachable within it.
#[derive(Debug, Clone)]
pub struct CheckoutHosts {
    /// Root directory of this checkout.
    pub dir: PathBuf,
    /// Daemon route (its label, plus its `proxy_path`) → the daemon it names.
    pub daemons: HashMap<String, DaemonHost>,
    /// Daemons left without a hostname because a worktree of the same
    /// project took their label. They are still daemons of this checkout, so
    /// they still count when telling checkouts that share a namespace apart.
    pub shadowed: Vec<DaemonHost>,
    /// Daemons left without a hostname because directories sharing a project
    /// label claim the same daemon label. Kept for the same reason as
    /// `shadowed`.
    pub colliding: Vec<DaemonHost>,
    /// `(namespace, name, checkout root)` of every daemon declared here, with
    /// or without a hostname. A primary checkout also holds its worktrees',
    /// so that one left out for a disputed label still counts.
    pub declared: Vec<Declaration>,
    /// Daemon routes claimed more than once, which route nowhere.
    pub contested: Vec<String>,
    /// The further directories combined into this checkout, when several
    /// share one project label. `dir` is the first of them.
    pub other_dirs: Vec<PathBuf>,
}

/// A daemon reachable under a checkout's hostname, and how its TLS is served.
///
/// The TLS settings are captured here, while the checkout's config is being
/// read anyway, rather than re-read per connection. That keeps the routing
/// decision and the hostname that carries it from ever coming from different
/// reads of the config: a `proxy_tls = "passthrough"` daemon cannot be listed
/// with its mode missing and be terminated with the proxy's certificate
/// because its config happened to be unreadable at that moment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DaemonHost {
    /// The daemon's namespace. Daemons of one checkout can have different
    /// ones when some are configured in a subdirectory.
    pub namespace: String,
    /// The daemon's name within its namespace.
    pub name: String,
    /// The project directory whose configuration declares the daemon: the
    /// checkout root, or a subdirectory such as `app/`.
    pub config_dir: PathBuf,
    /// Root of the checkout the daemon belongs to.
    pub checkout_dir: PathBuf,
    /// `proxy_tls` as the checkout's config had it, `None` when unset.
    pub proxy_tls: Option<crate::config_types::ProxyTlsMode>,
    /// `proxy_protocol` as the checkout's config had it, `None` when unset.
    pub proxy_protocol: Option<crate::config_types::ProxyProtocol>,
    /// `proxy_host_header` as the checkout's config had it, `None` when unset.
    pub proxy_host_header: Option<crate::config_types::ProxyHostHeader>,
    /// `proxy_tls_port`, or its shorter `proxy_port` spelling.
    pub proxy_tls_port: Option<u16>,
    /// Whether the daemon's `proxy_path` is removed from forwarded requests.
    pub proxy_strip_prefix: bool,
}

/// The routable daemons one project directory declares, before they are
/// combined with the rest of the checkout.
struct ProjectDirHosts {
    /// Daemon labels paired with the daemons they name, in config order.
    daemons: Vec<(String, DaemonHost)>,
    /// Labels two of this directory's daemons both claim. Neither keeps it,
    /// and no other directory may take it either.
    contested: Vec<String>,
    /// The `(namespace, name)` of every daemon declared here, including those
    /// with no hostname (`proxy = false`, no `port`) or a lost label.
    declared: Vec<(String, String)>,
    errors: Vec<String>,
}

/// Load the routable daemons one project directory declares.
///
/// Two daemons whose labels reduce to the same string are both dropped:
/// keeping either one would route half the requests to a daemon the user did
/// not name, and which of the two won would depend on config order.
fn load_project_dir(dir: &Path) -> Option<ProjectDirHosts> {
    let namespace = PitchforkToml::namespace_for_dir(dir).ok()?;
    let pt = PitchforkToml::all_merged_from(dir).ok()?;
    let mut daemons: Vec<(String, DaemonHost)> = Vec::new();
    let mut errors = Vec::new();
    let mut contested: Vec<String> = Vec::new();
    let mut declared: Vec<(String, String)> = Vec::new();
    for (id, config) in &pt.daemons {
        if id.namespace() != namespace {
            continue;
        }
        // Every copy counts toward a shared ID, even one with no hostname of
        // its own: it can still be the copy that is running.
        declared.push((namespace.clone(), id.name().to_string()));
        if config.port.is_none() {
            continue;
        }
        let Some(label) = daemon_route(id.name(), config) else {
            continue;
        };
        match daemons.iter().find(|(l, _)| *l == label) {
            Some((_, other)) => {
                errors.push(format!(
                    "daemon hostname label '{label}' in {} is claimed by both '{other}' and \
                     '{name}'. Rename one of them, set `proxy = \"<label>\"` on one, or give \
                     them different `proxy_path`s.",
                    dir.display(),
                    other = other.name,
                    name = id.name(),
                ));
                contested.push(label);
            }
            None => daemons.push((
                label,
                DaemonHost {
                    namespace: namespace.clone(),
                    name: id.name().to_string(),
                    config_dir: dir.to_path_buf(),
                    checkout_dir: dir.to_path_buf(),
                    proxy_tls: config.proxy_tls,
                    proxy_protocol: config.proxy_protocol,
                    proxy_host_header: config.proxy_host_header,
                    proxy_tls_port: config.effective_proxy_tls_port(),
                    proxy_strip_prefix: config.proxy_strip_prefix.unwrap_or(false),
                },
            )),
        }
    }
    daemons.retain(|(label, _)| !contested.contains(label));
    Some(ProjectDirHosts {
        daemons,
        contested,
        declared,
        errors,
    })
}

/// Whether `dir` is a project directory of its own: the nearest configuration
/// to it lives in it, rather than in a parent.
/// The project directory whose configuration a checkout root takes, when it
/// is the checkout's own.
///
/// A linked worktree can sit inside its primary checkout (`.worktrees/feature`).
/// Without a config of its own, the nearest one above it is the primary's,
/// which describes the primary checkout rather than this one. A config above
/// every checkout (outside any git repository) still applies.
fn checkout_project_dir(root: &Path) -> Option<PathBuf> {
    let found = PitchforkToml::project_dir_for(root)?;
    if is_in_git_checkout(&found) && checkout_root_of(&found) != checkout_root_of(root) {
        return None;
    }
    Some(found)
}

/// Whether a project rooted at `subdir` of a checkout is configured there.
fn has_project_dir(root: &Path, subdir: &Path) -> bool {
    if subdir.as_os_str().is_empty() {
        checkout_project_dir(root).is_some()
    } else {
        is_project_dir(&root.join(subdir))
    }
}

fn is_project_dir(dir: &Path) -> bool {
    PitchforkToml::project_dir_for(dir)
        .is_some_and(|found| canonicalize_best_effort(&found) == canonicalize_best_effort(dir))
}

/// Drop every hostname of a daemon ID that two directories of one checkout
/// both declare, returning what was dropped.
///
/// Sibling subdirectories can set the same explicit `namespace` and daemon
/// name. The state file keeps one record per ID, so only one of them can run,
/// and a hostname of either would be answered by whichever copy is running.
/// `declared` lists every declaration, including those that lost their label
/// to the root or to a collision: such a copy can still be the one running.
/// The labels dropped are added to `contested`, so that neither the apex
/// daemon nor another directory sharing the project takes them.
fn drop_ids_declared_twice(
    root: &Path,
    declared: &[(String, String, PathBuf)],
    daemons: &mut HashMap<String, DaemonHost>,
    contested: &mut Vec<String>,
) -> Vec<String> {
    let mut shared: Vec<(String, String)> = Vec::new();
    let mut errors = Vec::new();
    for (i, (ns, name, dir)) in declared.iter().enumerate() {
        let id = (ns.clone(), name.clone());
        if shared.contains(&id) {
            continue;
        }
        let Some((_, _, other)) = declared[i + 1..]
            .iter()
            .find(|(n, m, d)| n == ns && m == name && d != dir)
        else {
            continue;
        };
        errors.push(format!(
            "daemon '{ns}/{name}' in {} is declared in both {} and {}, and only one of them \
             can run, so neither has a hostname. Give one of them a distinct `namespace`.",
            root.display(),
            dir.display(),
            other.display(),
        ));
        shared.push(id);
    }
    daemons.retain(|label, d| {
        let dropped = shared.contains(&(d.namespace.clone(), d.name.clone()));
        if dropped {
            contested.push(label.clone());
        }
        !dropped
    });
    errors
}

impl CheckoutHosts {
    /// Whether a daemon here asks for a hostname, whether or not it got one.
    fn wants_hostname(&self) -> bool {
        !self.daemons.is_empty() || !self.contested.is_empty()
    }

    /// Load the routable daemons of one checkout, along with any collisions
    /// found while doing so.
    ///
    /// The configuration of the project's own directory, `subdir` of the
    /// checkout (empty for the checkout itself), comes first. Each directory in
    /// `nested` — a path relative to the root, such as `app` for a monorepo
    /// that keeps its `pitchfork.toml` in `app/` — then adds its daemons under
    /// the labels still free. The same relative paths apply to every checkout
    /// of a project, so a worktree's `app/` is found the same way as the
    /// primary's. A path that is not a project directory in this checkout
    /// (a branch without it, say) adds nothing.
    ///
    /// A label the root already uses stays the root's, which is what it
    /// routed to before any subdirectory was known; that includes a label two
    /// of the root's own daemons contest, which routes nowhere. A label
    /// claimed more than once among the subdirectories is dropped, for the
    /// same reason as a collision within one config.
    fn load(root: &Path, subdir: &Path, nested: &[PathBuf]) -> Option<(Self, Vec<String>)> {
        let main = join_subdir(root, subdir);
        let mut daemons: HashMap<String, DaemonHost> = HashMap::new();
        let mut errors = Vec::new();
        // Labels no daemon gets, because more than one claims them.
        let mut contested: Vec<String> = Vec::new();
        let mut declared: Vec<(String, String, PathBuf)> = Vec::new();
        let mut loaded_any = false;
        let mut failed_any = false;
        // With no project configuration at or above the root, the root's
        // namespace is the global one, and global daemons belong to no project.
        if has_project_dir(root, subdir) {
            // A checkout whose root config cannot be read is left out, so it
            // cannot collide with a healthy checkout's label.
            let found = load_project_dir(&main)?;
            loaded_any = true;
            errors.extend(found.errors);
            daemons.extend(found.daemons);
            contested.extend(found.contested);
            declared.extend(
                found
                    .declared
                    .into_iter()
                    .map(|(ns, name)| (ns, name, main.clone())),
            );
        }
        let root_labels: Vec<String> = daemons.keys().chain(&contested).cloned().collect();

        for rel in nested {
            let dir = root.join(rel);
            if !is_project_dir(&dir) {
                continue;
            }
            let Some(found) = load_project_dir(&dir) else {
                failed_any = true;
                continue;
            };
            loaded_any = true;
            errors.extend(found.errors);
            declared.extend(
                found
                    .declared
                    .into_iter()
                    .map(|(ns, name)| (ns, name, dir.clone())),
            );
            for label in found.contested {
                // The root keeps its labels whatever a subdirectory does.
                if root_labels.contains(&label) || contested.contains(&label) {
                    continue;
                }
                if let Some(other) = daemons.get(&label) {
                    errors.push(format!(
                        "daemon hostname label '{label}' in {} is claimed by more than one \
                         daemon in {}, so '{}/{}' has no hostname. Set `proxy = \"<label>\"` \
                         on it to give it one.",
                        root.display(),
                        dir.display(),
                        other.namespace,
                        other.name,
                    ));
                }
                contested.push(label);
            }
            for (label, host) in found.daemons {
                // A passthrough daemon takes its whole hostname, so it cannot
                // have one that the root serves some paths of.
                let takes_root_paths = host
                    .proxy_tls
                    .is_some_and(crate::config_types::ProxyTlsMode::is_passthrough)
                    && root_labels.iter().any(|r| split_route(r).0 == label);
                if root_labels.contains(&label) || takes_root_paths {
                    errors.push(format!(
                        "daemon hostname label '{label}' is used by the project at {}, \
                         so '{}/{}' in {} has no hostname. Set `proxy = \"<label>\"` on it to \
                         give it one.",
                        main.display(),
                        host.namespace,
                        host.name,
                        dir.display(),
                    ));
                    continue;
                }
                match daemons.get(&label) {
                    Some(other) => errors.push(format!(
                        "daemon hostname label '{label}' in {} is claimed by both '{}/{}' and \
                         '{}/{}'. Rename one of them, or set `proxy = \"<label>\"` on one.",
                        root.display(),
                        other.namespace,
                        other.name,
                        host.namespace,
                        host.name,
                    )),
                    None if contested.contains(&label) => errors.push(format!(
                        "daemon hostname label '{label}' in {} is claimed by more than one \
                         daemon, so '{}/{}' in {} has no hostname. Set `proxy = \"<label>\"` \
                         on it to give it one.",
                        root.display(),
                        host.namespace,
                        host.name,
                        dir.display(),
                    )),
                    None => {
                        daemons.insert(label, host);
                        continue;
                    }
                }
                if !contested.contains(&label) {
                    contested.push(label);
                }
            }
        }
        for label in &contested {
            daemons.remove(label);
        }
        // Nothing here could be read at all: as unreadable as a broken root.
        if failed_any && !loaded_any {
            return None;
        }
        errors.extend(drop_ids_declared_twice(
            root,
            &declared,
            &mut daemons,
            &mut contested,
        ));
        for host in daemons.values_mut() {
            host.checkout_dir = root.to_path_buf();
        }
        let mut hosts = Self {
            dir: main,
            daemons,
            shadowed: Vec::new(),
            colliding: Vec::new(),
            declared: declared
                .into_iter()
                .map(|(namespace, name, dir)| Declaration {
                    namespace,
                    name,
                    checkout: root.to_path_buf(),
                    dir,
                })
                .collect(),
            contested,
            other_dirs: Vec::new(),
        };
        errors.extend(hosts.drop_paths_under_passthrough());
        Some((hosts, errors))
    }

    /// Drop the `proxy_path` routes of a label whose own daemon uses TLS
    /// passthrough, returning what was dropped.
    ///
    /// The proxy splices such a hostname's connections without decrypting them,
    /// so it never sees a path to route on.
    fn drop_paths_under_passthrough(&mut self) -> Vec<String> {
        let mut unreachable: Vec<String> = self
            .daemons
            .keys()
            .filter(|route| {
                let (label, path) = split_route(route);
                !path.is_empty()
                    && self.daemons.get(label).is_some_and(|d| {
                        d.proxy_tls
                            .is_some_and(crate::config_types::ProxyTlsMode::is_passthrough)
                    })
            })
            .cloned()
            .collect();
        unreachable.sort();
        let mut errors = Vec::new();
        for route in unreachable {
            let Some(host) = self.daemons.remove(&route) else {
                continue;
            };
            let (label, path) = split_route(&route);
            errors.push(format!(
                "'{}/{}' in {} has `proxy_path = \"{path}\"` on daemon hostname label '{label}', \
                 whose daemon uses `proxy_tls = \"passthrough\"`. The proxy cannot see paths \
                 there, so it gets no address. Give it another `proxy` label.",
                host.namespace,
                host.name,
                host.config_dir.display(),
            ));
            self.contested.push(route);
            self.colliding.push(host);
        }
        errors
    }

    /// The daemon that serves `path` under `label`: the one with the longest
    /// matching `proxy_path`, or the one without any.
    fn route(&self, label: &str, path: &str) -> RouteMatch<'_> {
        let mut claimed = false;
        let mut best: Option<(&str, Option<&DaemonHost>)> = None;
        let routes = self.daemons.iter().map(|(route, d)| (route, Some(d)));
        for (route, daemon) in routes.chain(self.contested.iter().map(|route| (route, None))) {
            let (route_label, prefix) = split_route(route);
            if route_label != label {
                continue;
            }
            claimed = true;
            if path_covers(prefix, path) && best.is_none_or(|(b, _)| prefix.len() > b.len()) {
                best = Some((prefix, daemon));
            }
        }
        match best {
            Some((prefix, Some(daemon))) => RouteMatch::Daemon(daemon, prefix),
            // Falling back to a shorter prefix would send the request to a
            // daemon that did not ask for it.
            Some((prefix, None)) => RouteMatch::Contested(prefix),
            None if claimed => RouteMatch::NoPath,
            None => RouteMatch::Unclaimed,
        }
    }

    /// The checkout's directory, unless several directories make it up.
    pub fn sole_dir(&self) -> Option<PathBuf> {
        self.other_dirs.is_empty().then(|| self.dir.clone())
    }

    /// Sorted daemon labels, for listings and error pages.
    pub fn labels(&self) -> Vec<String> {
        let mut labels: Vec<String> = self.daemons.keys().cloned().collect();
        labels.sort();
        labels
    }

    /// Daemons of this checkout that lost their hostname.
    fn unrouted(&self) -> impl Iterator<Item = &DaemonHost> {
        self.shadowed.iter().chain(&self.colliding)
    }
}

/// What a daemon label and a request path lead to in one checkout.
enum RouteMatch<'a> {
    /// This daemon, by this `proxy_path` (empty when it has none).
    Daemon(&'a DaemonHost, &'a str),
    /// More than one daemon claims the path, so it routes to none.
    Contested(&'a str),
    /// The label is in use, but by no daemon that takes the path.
    NoPath,
    /// No daemon uses the label.
    Unclaimed,
}

/// A project and its checkouts, keyed by hostname label.
#[derive(Debug, Clone)]
pub struct ProjectHosts {
    pub label: String,
    pub primary: CheckoutHosts,
    /// The primary checkout's `primary_label`, when set and not taken by a
    /// worktree.
    pub primary_label: Option<String>,
    /// Worktree label → checkout.
    pub worktrees: HashMap<String, CheckoutHosts>,
    /// Worktree labels a directory sharing this project rejected as claimed
    /// twice. Hostnames under them route nowhere.
    pub rejected_worktrees: Vec<String>,
}

impl ProjectHosts {
    fn has_daemons(&self) -> bool {
        self.checkouts()
            .any(|c| c.daemons.values().chain(c.unrouted()).next().is_some())
    }

    /// Every checkout of this project: its primary and each linked worktree.
    pub fn checkouts(&self) -> impl Iterator<Item = &CheckoutHosts> {
        std::iter::once(&self.primary).chain(self.worktrees.values())
    }

    /// The hostname (without TLD) of the daemon `label` in a worktree, or in
    /// the primary checkout when `worktree` is `None`. A path on the label
    /// stays on the hostname (see [`split_route`]).
    pub fn host(&self, worktree: Option<&str>, label: &str) -> String {
        join_labels(
            label,
            worktree.or(self.primary_label.as_deref()),
            &self.label,
        )
    }

    /// The hostnames (without TLD) of a checkout's daemons, leaving out the
    /// ones too long to route.
    pub fn daemon_hosts(&self, worktree: Option<&str>, checkout: &CheckoutHosts) -> Vec<String> {
        let labels = checkout.labels();
        let hosts = labels.iter().map(|l| self.host(worktree, l));
        hosts.filter(|h| hostname_fits(h)).collect()
    }

    /// Sorted worktree labels.
    pub fn worktree_labels(&self) -> Vec<String> {
        let mut labels: Vec<String> = self.worktrees.keys().cloned().collect();
        labels.sort();
        labels
    }
}

/// All projects the proxy can route to, keyed by project label.
#[derive(Debug, Clone, Default)]
pub struct HostRegistry {
    pub projects: HashMap<String, ProjectHosts>,
    /// Declarations of projects left out of `projects`, which still count in
    /// [`HostRegistry::shares_daemon_id`].
    unrouted_declared: Vec<Declaration>,
    /// Label collisions found while loading, reported to the user as-is.
    pub errors: Vec<String>,
}

/// What a hostname resolves to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostTarget {
    /// A daemon in one of the project's checkouts.
    Daemon {
        project: String,
        worktree: Option<String>,
        /// Root of the checkout the hostname names.
        dir: PathBuf,
        /// The project directory that declares the daemon, where an
        /// auto-start loads its configuration from.
        config_dir: PathBuf,
        namespace: String,
        daemon: String,
        /// `proxy_tls` as the checkout's config had it when the registry was
        /// built, so routing and the hostname come from one read.
        proxy_tls: Option<crate::config_types::ProxyTlsMode>,
        /// `proxy_protocol`, from the same read.
        proxy_protocol: Option<crate::config_types::ProxyProtocol>,
        /// `proxy_host_header`, from the same read.
        proxy_host_header: Option<crate::config_types::ProxyHostHeader>,
        /// `proxy_tls_port`, from the same read.
        proxy_tls_port: Option<u16>,
        /// How many leading bytes of the request's path to remove: the length
        /// of the matched `proxy_path` with `proxy_strip_prefix`, else 0.
        strip_prefix: usize,
    },
    /// `<project>.<tld>` — reserved for the project page.
    ProjectPage { project: String },
    /// `<worktree>.<project>.<tld>` — reserved for the stack page.
    WorktreePage { project: String, worktree: String },
    /// The rightmost label is not a known project.
    UnknownProject { known: Vec<String> },
    /// The project is known but the daemon label is not.
    UnknownDaemon {
        project: String,
        worktree: Option<String>,
        known: Vec<String>,
    },
}

/// Group a project's worktree checkouts by label.
///
/// Two worktrees that reduce to the same label are both dropped and reported:
/// routing one of them would answer half the requests with the other's content,
/// which is worse than not routing the label at all.
fn group_worktrees(
    project: &str,
    found: Vec<(String, CheckoutHosts)>,
) -> (HashMap<String, CheckoutHosts>, Vec<String>) {
    let mut kept: HashMap<String, CheckoutHosts> = HashMap::new();
    let mut errors = Vec::new();
    let mut colliding: Vec<String> = Vec::new();
    for (label, hosts) in found {
        match kept.get(&label) {
            Some(existing) if existing.dir == hosts.dir => continue,
            Some(existing) => {
                errors.push(format!(
                    "worktree label '{label}' in project '{project}' is claimed by two \
                     directories: {} and {}. Set `worktree_label` in one of them.",
                    existing.dir.display(),
                    hosts.dir.display(),
                ));
                colliding.push(label);
            }
            None => {
                kept.insert(label, hosts);
            }
        }
    }
    for label in colliding {
        kept.remove(&label);
    }
    (kept, errors)
}

/// How long a project's worktree discovery stays cached.
///
/// `pitchfork list` derives a hostname for every daemon it prints, and each one
/// would otherwise re-enumerate the project's worktrees. Only the enumeration
/// is cached: configuration is re-read every time, so a label that starts
/// colliding stops being advertised at once, and only a brand-new worktree
/// directory can take up to this long to appear.
const WORKTREE_CACHE_TTL: std::time::Duration = std::time::Duration::from_secs(2);

struct WorktreeCache {
    entries: HashMap<PathBuf, (std::time::Instant, std::sync::Arc<Vec<PathBuf>>)>,
}

static WORKTREE_CACHE: once_cell::sync::Lazy<std::sync::Mutex<WorktreeCache>> =
    once_cell::sync::Lazy::new(|| {
        std::sync::Mutex::new(WorktreeCache {
            entries: HashMap::new(),
        })
    });

/// The linked worktree roots of a project, cached briefly.
fn cached_worktree_dirs(primary: &Path) -> std::sync::Arc<Vec<PathBuf>> {
    let now = std::time::Instant::now();
    {
        let cache = WORKTREE_CACHE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((expires_at, dirs)) = cache.entries.get(primary)
            && now < *expires_at
        {
            return std::sync::Arc::clone(dirs);
        }
    } // lock released before any I/O

    let dirs = std::sync::Arc::new(worktree_dirs(primary));

    let mut cache = WORKTREE_CACHE.lock().unwrap_or_else(|e| e.into_inner());
    cache.entries.retain(|_, (expires_at, _)| now < *expires_at);
    cache.entries.insert(
        primary.to_path_buf(),
        (now + WORKTREE_CACHE_TTL, std::sync::Arc::clone(&dirs)),
    );
    dirs
}

/// Report a configuration problem once per distinct message.
///
/// A label collision persists until someone renames something, while the
/// registry behind it is rebuilt every couple of seconds and on every CLI
/// invocation. Logging each rebuild would fill the supervisor log with the same
/// line; the user needs to read it once.
pub fn warn_once(message: &str) {
    static SEEN: once_cell::sync::Lazy<std::sync::Mutex<std::collections::HashSet<String>>> =
        once_cell::sync::Lazy::new(|| std::sync::Mutex::new(std::collections::HashSet::new()));

    let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    // Distinct messages are bounded by the configuration, but a pathological
    // one should not grow the set forever.
    if seen.len() > 256 {
        seen.clear();
    }
    if seen.insert(message.to_string()) {
        log::warn!("{message}");
    }
}

/// Directories that may contain a project pitchfork knows about.
///
/// Only persisted knowledge counts: the namespace registry, the legacy slug
/// registry, and the directories of daemons in the state file. The current
/// directory is deliberately absent, because it differs between the supervisor
/// and each CLI invocation, and a registry that depended on it would let the
/// CLI advertise a hostname the proxy does not route — or refuse one it does.
fn candidate_dirs() -> Vec<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    for (_, entry) in PitchforkToml::read_global_namespaces() {
        candidates.push(entry.dir);
    }
    for (_, entry) in PitchforkToml::read_global_slugs() {
        if let Some(dir) = entry.resolve_dir() {
            candidates.push(dir);
        }
    }
    if let Ok(state) = crate::state_file::StateFile::read(&*crate::env::PITCHFORK_STATE_FILE) {
        for daemon in state.daemons.values() {
            if let Some(dir) = &daemon.dir {
                candidates.push(dir.clone());
            }
            // The directory of the config that declares the daemon, which its
            // working directory (`dir = ".."`, say) need not be inside. A
            // project configured in a subdirectory is found through it.
            if let Some(dir) = &daemon.watch_base_dir
                && daemon.dir.as_ref() != Some(dir)
            {
                candidates.push(dir.clone());
            }
        }
    }
    candidates
}

/// The error for two projects that reduce to one label.
///
/// When either label came from a registration, a registered label outranks a
/// namespace, so setting a `namespace` cannot resolve the clash; the advice is
/// to register a different label instead.
fn project_label_collision_message(
    label: &str,
    first: &Path,
    second: &Path,
    from_registration: bool,
) -> String {
    let advice = if from_registration {
        "Register a different label for one of them with \
         `pitchfork config add <file> --label <other>`, or, if they are parts of one project, \
         register each with `--label <label> --shared`."
    } else {
        "Set a distinct top-level `namespace` in one of them."
    };
    format!(
        "project label '{label}' is claimed by two directories: {} and {}. {advice}",
        first.display(),
        second.display(),
    )
}

/// Linked worktree roots recorded in a checkout's git common directory.
///
/// Each `<common>/worktrees/<name>/gitdir` holds the path of that worktree's
/// own `.git` file, whose parent is the worktree root. Reading them directly
/// costs no subprocess and still works when `git` is unavailable, so it
/// complements the `git worktree list` discovery that also covers jj.
fn linked_worktree_dirs(primary: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(primary.join(".git/worktrees")) else {
        return vec![];
    };
    entries
        .filter_map(|entry| {
            let gitdir = std::fs::read_to_string(entry.ok()?.path().join("gitdir")).ok()?;
            let git_file = PathBuf::from(gitdir.trim());
            git_file.parent().map(Path::to_path_buf)
        })
        .collect()
}

/// Every linked worktree root of a project, from both discovery sources.
///
/// `git worktree list` also covers jj workspaces, and the `gitdir` pointers
/// cover repositories where `git` is unavailable or errors.
fn worktree_dirs(primary: &Path) -> Vec<PathBuf> {
    if !crate::settings::settings().general.worktree {
        return vec![];
    }
    let mut dirs: Vec<PathBuf> = Vec::new();
    let found = crate::proxy::worktree::discover_worktrees(primary)
        .into_iter()
        .map(|entry| entry.path)
        .chain(linked_worktree_dirs(primary));
    for path in found {
        let Some(wt_dir) = detect_checkout(&path).worktree else {
            continue; // the primary checkout itself
        };
        if !dirs.contains(&wt_dir) {
            dirs.push(wt_dir);
        }
    }
    dirs
}

/// Where a directory's project configuration sits inside its checkout, when
/// that is below the checkout root: `app` for `<checkout>/app/pitchfork.toml`.
fn nested_project_subdir(dir: &Path, checkout: &Checkout) -> Option<PathBuf> {
    let config_dir = canonicalize_best_effort(&PitchforkToml::project_dir_for(dir)?);
    let rel = config_dir.strip_prefix(checkout.root()).ok()?;
    (!rel.as_os_str().is_empty()).then(|| rel.to_path_buf())
}

/// Collapse known directories to distinct primary checkouts, each with the
/// subdirectories (relative to a checkout root) that hold a project of their
/// own.
///
/// A subdirectory found in any checkout of a project applies to all of them:
/// a daemon started from `feature-a/app` makes the primary's `app/` routable
/// too, and the other way round.
fn projects_by_primary(dirs: &[PathBuf]) -> Vec<(PathBuf, Vec<PathBuf>)> {
    let mut primaries: Vec<(PathBuf, Vec<PathBuf>)> = Vec::new();
    for dir in dirs {
        if !dir.exists() {
            continue;
        }
        let checkout = detect_checkout(dir);
        let nested = nested_project_subdir(dir, &checkout);
        let idx = match primaries.iter().position(|(p, _)| *p == checkout.primary) {
            Some(idx) => idx,
            None => {
                primaries.push((checkout.primary.clone(), Vec::new()));
                primaries.len() - 1
            }
        };
        if let Some(rel) = nested
            && !primaries[idx].1.contains(&rel)
        {
            primaries[idx].1.push(rel);
        }
    }
    // Which subdirectory claims a contested label first must not depend on
    // the order the state file lists its daemons in.
    for (_, nested) in &mut primaries {
        nested.sort();
    }
    primaries
}

/// One project of a repository: the checkout itself, or a subdirectory that a
/// registration gave a label of its own.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct ProjectRoot {
    /// The primary checkout.
    primary: PathBuf,
    /// Where the project sits below the checkout root, empty for the checkout.
    subdir: PathBuf,
    label: String,
    /// Subdirectories, relative to the checkout root, whose daemons use this
    /// project's hostnames.
    nested: Vec<PathBuf>,
}

impl ProjectRoot {
    /// Where `worktree_label` and `primary_label` are looked for below a
    /// checkout root.
    fn configured(&self) -> Vec<PathBuf> {
        Some(&self.subdir)
            .filter(|s| !s.as_os_str().is_empty())
            .into_iter()
            .chain(&self.nested)
            .cloned()
            .collect()
    }
}

/// `subdir` of a checkout or worktree root.
fn join_subdir(root: &Path, subdir: &Path) -> PathBuf {
    if subdir.as_os_str().is_empty() {
        root.to_path_buf()
    } else {
        root.join(subdir)
    }
}

/// Divide a repository's project directories into projects.
///
/// A subdirectory registered with a label other than that of the project
/// around it is a project of its own, along with whatever is configured below
/// it. Every other subdirectory belongs to the closest project above it.
/// `label` is the checkout's own, `None` when it cannot have one.
fn split_projects(
    primary: PathBuf,
    label: Option<String>,
    nested: Vec<PathBuf>,
) -> Vec<ProjectRoot> {
    // Subdirectory and label; the checkout comes first.
    let mut roots: Vec<(PathBuf, Option<String>)> = vec![(PathBuf::new(), label)];
    let closest = |roots: &[(PathBuf, Option<String>)], dir: &Path| {
        roots
            .iter()
            .rposition(|(subdir, _)| dir.starts_with(subdir))
            .unwrap_or(0)
    };
    // Sorted by path, so a directory is seen before anything below it.
    for (subdir, registered) in crate::extra_configs::labels_below_checkout(&primary) {
        if !nested.contains(&subdir) {
            continue;
        }
        let Some(registered) = sanitize_label(&registered) else {
            continue;
        };
        if roots[closest(&roots, &subdir)].1.as_ref() != Some(&registered) {
            roots.push((subdir, Some(registered)));
        }
    }
    let mut members: Vec<Vec<PathBuf>> = vec![Vec::new(); roots.len()];
    for dir in nested {
        let idx = closest(&roots, &dir);
        if roots[idx].0 != dir {
            members[idx].push(dir);
        }
    }
    roots
        .into_iter()
        .zip(members)
        .filter_map(|((subdir, label), nested)| {
            Some(ProjectRoot {
                primary: primary.clone(),
                subdir,
                label: label?,
                nested,
            })
        })
        .collect()
}

/// Every project among the known directories.
fn known_projects(dirs: &[PathBuf]) -> Vec<ProjectRoot> {
    projects_by_primary(dirs)
        .into_iter()
        .flat_map(|(primary, nested)| {
            let label = project_label(&primary);
            split_projects(primary, label, nested)
        })
        .collect()
}

/// Build one project's checkouts: its primary and every linked worktree.
///
/// Returns the project together with the label collisions found inside it.
/// Configuration is read fresh on every call, so a collision introduced by an
/// edit takes effect immediately; only `worktree_dirs` may be cached.
fn build_project_hosts(root: &ProjectRoot, worktrees: &[PathBuf]) -> (ProjectHosts, Vec<String>) {
    let mut loaded = load_project(root, worktrees);
    loaded.errors.extend(settle_primary(&mut loaded.project));
    (loaded.project, loaded.errors)
}

/// A project directory's checkouts, before settling what its primary checkout
/// keeps.
struct LoadedProject {
    project: ProjectHosts,
    errors: Vec<String>,
    /// Worktree labels rejected because two of this directory's worktrees
    /// claim them.
    rejected: Vec<String>,
    /// Whether any checkout, a rejected one included, asks for a hostname.
    routes: bool,
}

/// Load a project's checkouts.
fn load_project(root: &ProjectRoot, worktrees: &[PathBuf]) -> LoadedProject {
    let ProjectRoot {
        primary,
        subdir,
        label,
        nested,
    } = root;
    let configured = root.configured();
    // An unreadable primary checkout routes nothing itself, but its healthy
    // worktrees still do.
    let (primary_hosts, mut errors) =
        CheckoutHosts::load(primary, subdir, nested).unwrap_or_else(|| {
            (
                CheckoutHosts {
                    dir: join_subdir(primary, subdir),
                    daemons: HashMap::new(),
                    shadowed: Vec::new(),
                    colliding: Vec::new(),
                    declared: Vec::new(),
                    contested: Vec::new(),
                    other_dirs: Vec::new(),
                },
                Vec::new(),
            )
        });
    let mut project = ProjectHosts {
        label: label.clone(),
        primary: primary_hosts,
        primary_label: primary_label(primary, &configured),
        worktrees: HashMap::new(),
        rejected_worktrees: Vec::new(),
    };

    let mut found: Vec<(String, CheckoutHosts)> = Vec::new();
    for wt_dir in worktrees {
        // With known subdirectories, a worktree that has none of them and no
        // root config either (a branch without the project) would only take
        // its label from a worktree that does.
        if !configured.is_empty()
            && !has_project_dir(wt_dir, subdir)
            && !nested.iter().any(|rel| is_project_dir(&wt_dir.join(rel)))
        {
            continue;
        }
        let Some((hosts, wt_errors)) = CheckoutHosts::load(wt_dir, subdir, nested) else {
            continue;
        };
        // Its daemons count for shared IDs even if its label routes nowhere.
        project
            .primary
            .declared
            .extend(hosts.declared.iter().cloned());
        let Some(wt_label) = worktree_label(wt_dir, &configured) else {
            continue;
        };
        errors.extend(wt_errors);
        found.push((wt_label, hosts));
    }
    // Asked before grouping, which drops the worktrees of a disputed label.
    let routes = std::iter::once(&project.primary)
        .chain(found.iter().map(|(_, hosts)| hosts))
        .any(CheckoutHosts::wants_hostname);
    let claimed: Vec<String> = found.iter().map(|(label, _)| label.clone()).collect();
    let (worktrees, wt_errors) = group_worktrees(label, found);
    let rejected = claimed
        .into_iter()
        .filter(|label| !worktrees.contains_key(label))
        .collect();
    project.worktrees = worktrees;
    errors.extend(wt_errors);
    LoadedProject {
        project,
        errors,
        rejected,
        routes,
    }
}

/// Settle which of the primary checkout's labels the worktrees leave it.
fn settle_primary(project: &mut ProjectHosts) -> Vec<String> {
    let mut errors = Vec::new();
    let label = &project.label;
    // A worktree keeps a label that the primary checkout also asks for.
    if let Some(taken) = &project.primary_label
        && let Some(worktree) = project.worktrees.get(taken)
    {
        errors.push(format!(
            "`primary_label` '{taken}' of project '{label}' is also the label of the worktree \
             at {}, so the primary checkout has no label. Set a different `primary_label`, or \
             a different `worktree_label` for the worktree.",
            worktree.dir.display(),
        ));
        project.primary_label = None;
    }
    if let Some(taken) = &project.primary_label
        && project.rejected_worktrees.contains(taken)
    {
        errors.push(format!(
            "`primary_label` '{taken}' of project '{label}' is also a disputed worktree label, \
             so the primary checkout has no label. Set a different `primary_label`.",
        ));
        project.primary_label = None;
    }
    errors.extend(shadow_primary_daemons(project));
    errors
}

/// Combine the directories that share a project label into one project.
///
/// Primary checkouts combine with each other, and so do worktrees that have the
/// same label. A daemon label two of them claim routes to neither, as it does
/// inside one checkout.
fn build_shared_project(
    label: &str,
    members: &[ProjectRoot],
    worktrees_of: impl Fn(&Path) -> Vec<PathBuf>,
) -> (ProjectHosts, Vec<String>) {
    let mut members: Vec<_> = members.iter().collect();
    // Which directory a listing shows first must not depend on lookup order.
    members.sort();
    let mut errors = Vec::new();
    let mut primaries = Vec::new();
    let mut primary_labels: Vec<String> = Vec::new();
    let mut worktrees: std::collections::BTreeMap<String, Vec<CheckoutHosts>> = Default::default();
    let mut rejected_worktrees: Vec<String> = Vec::new();
    let mut loaded: Vec<_> = members
        .into_iter()
        .map(|member| load_project(member, &worktrees_of(&member.primary)))
        .collect();
    // A member with nothing to route claims no `primary_label` and no worktree.
    // It comes last: it only adds what it declares.
    loaded.sort_by_key(|member| !member.routes);
    for LoadedProject {
        project,
        errors: found,
        rejected,
        routes,
    } in loaded
    {
        errors.extend(found);
        if routes {
            rejected_worktrees.extend(rejected);
            if let Some(label) = project.primary_label
                && !primary_labels.contains(&label)
            {
                primary_labels.push(label);
            }
        }
        primaries.push(project.primary);
        for (wt_label, hosts) in project.worktrees {
            if routes {
                worktrees.entry(wt_label).or_default().push(hosts);
            } else if let Some(parts) = worktrees.get_mut(&wt_label) {
                parts.push(hosts);
            }
        }
    }
    if primary_labels.len() > 1 {
        errors.push(format!(
            "the directories sharing project label '{label}' set different `primary_label`s \
             ({}), so none is used. Set the same one in each.",
            primary_labels.join(", "),
        ));
        primary_labels.clear();
    }
    let mut project = ProjectHosts {
        label: label.to_string(),
        primary: merge_checkouts(label, primaries, &mut errors).expect("a project has a member"),
        primary_label: primary_labels.pop(),
        worktrees: HashMap::new(),
        rejected_worktrees: Vec::new(),
    };
    // Another directory's worktree does not inherit a label that was disputed.
    rejected_worktrees.sort();
    rejected_worktrees.dedup();
    for wt_label in &rejected_worktrees {
        worktrees.remove(wt_label);
    }
    project.rejected_worktrees = rejected_worktrees;
    for (wt_label, parts) in worktrees {
        if let Some(hosts) = merge_checkouts(label, parts, &mut errors) {
            project.worktrees.insert(wt_label, hosts);
        }
    }
    errors.extend(settle_primary(&mut project));
    (project, errors)
}

/// Merge the same-named checkouts of the directories sharing a project label.
fn merge_checkouts(
    project: &str,
    parts: Vec<CheckoutHosts>,
    errors: &mut Vec<String>,
) -> Option<CheckoutHosts> {
    let mut parts = parts.into_iter();
    let mut merged = parts.next()?;
    for part in parts {
        let part_dir = part.dir.clone();
        merged.other_dirs.push(part.dir);
        merged.colliding.extend(part.colliding);
        merged.declared.extend(part.declared);
        let mut daemons: Vec<(String, DaemonHost)> = part.daemons.into_iter().collect();
        daemons.sort_by(|a, b| a.0.cmp(&b.0));
        for (label, host) in daemons {
            let other = merged.daemons.remove(&label);
            if other.is_none() && !merged.contested.contains(&label) {
                merged.daemons.insert(label, host);
                continue;
            }
            let first = other.as_ref().map_or_else(String::new, |o| {
                format!(
                    "'{}/{}' in {} and ",
                    o.namespace,
                    o.name,
                    o.config_dir.display()
                )
            });
            errors.push(format!(
                "daemon hostname label '{label}' in project '{project}' is claimed by {first}\
                 '{}/{}' in {}, so it routes to neither. Set `proxy = \"<label>\"` on one of them.",
                host.namespace,
                host.name,
                host.config_dir.display(),
            ));
            if !merged.contested.contains(&label) {
                merged.contested.push(label);
            }
            merged.colliding.extend(other);
            merged.colliding.push(host);
        }
        for label in part.contested {
            if let Some(other) = merged.daemons.remove(&label) {
                errors.push(format!(
                    "daemon hostname label '{label}' of '{}/{}' in {} is also claimed more than \
                     once in {}, so it routes to none of them.",
                    other.namespace,
                    other.name,
                    other.config_dir.display(),
                    part_dir.display(),
                ));
                merged.colliding.push(other);
            }
            if !merged.contested.contains(&label) {
                merged.contested.push(label);
            }
        }
    }
    errors.extend(merged.drop_paths_under_passthrough());
    Some(merged)
}

/// Take a primary-checkout daemon's hostname away when a worktree claims the
/// same label, and report each such clash.
///
/// The proxy reads a label left of the project as a worktree first, so
/// `api.<project>` opens the `api` worktree's page even when the primary
/// checkout has an `api` daemon. Leaving that daemon in the checkout would
/// advertise a URL that never reaches it.
fn shadow_primary_daemons(project: &mut ProjectHosts) -> Vec<String> {
    // A labeled primary checkout advertises `<daemon>.<label>.<project>`, which
    // no worktree label can take.
    if project.primary_label.is_some() {
        return Vec::new();
    }
    let mut clashing: Vec<String> = project
        .primary
        .daemons
        .keys()
        .filter(|route| {
            let (label, _) = split_route(route);
            project.worktrees.contains_key(label)
                || project.rejected_worktrees.iter().any(|r| r == label)
        })
        .cloned()
        .collect();
    clashing.sort();
    let mut errors = Vec::new();
    for route in clashing {
        let Some(daemon) = project.primary.daemons.remove(&route) else {
            continue;
        };
        let (label, _) = split_route(&route);
        let Some(worktree) = project.worktrees.get(label) else {
            errors.push(format!(
                "daemon hostname label '{label}' of '{}/{}' in {} is also a disputed worktree \
                 label, so it gets no hostname. Set `proxy = \"<label>\"` on it.",
                daemon.namespace,
                daemon.name,
                daemon.config_dir.display(),
            ));
            project.primary.shadowed.push(daemon);
            continue;
        };
        let worktree_dir = &worktree.dir;
        errors.push(format!(
            "daemon hostname label '{label}' of '{id}' in {primary} is also the label of the \
             worktree at {worktree}, so '{label}.{project}' opens that worktree's page and '{id}' \
             gets no hostname. Set a different `worktree_label` for the worktree, or set \
             `proxy = \"<label>\"` on '{id}'.",
            id = format_args!("{}/{}", daemon.namespace, daemon.name),
            primary = daemon.config_dir.display(),
            worktree = worktree_dir.display(),
            project = project.label,
        ));
        project.primary.shadowed.push(daemon);
    }
    errors
}

/// Build a project the way the proxy routes it, reusing a brief cache of its
/// worktree enumeration.
fn project_hosts_for(members: &[ProjectRoot]) -> ProjectHosts {
    let (project, errors) = match members {
        [root] => {
            let worktrees = cached_worktree_dirs(&root.primary);
            build_project_hosts(root, &worktrees)
        }
        _ => build_shared_project(&members[0].label, members, |primary| {
            cached_worktree_dirs(primary).to_vec()
        }),
    };
    for err in errors {
        warn_once(&err);
    }
    project
}

impl HostRegistry {
    /// Build the registry from every project pitchfork knows about.
    ///
    /// Candidate directories come from the current directory, the namespace
    /// registry, the legacy slug registry, and the directories of daemons in
    /// the state file. Each is mapped to its primary checkout, whose linked
    /// worktrees are then discovered.
    ///
    /// A project the supervisor has never seen — never started, never
    /// registered — is therefore not routable from another directory yet.
    pub fn build() -> Self {
        Self::from_dirs(&candidate_dirs())
    }

    /// Build the registry from an explicit list of project directories.
    pub fn from_dirs(dirs: &[PathBuf]) -> Self {
        let mut registry = Self::default();
        let mut by_label: indexmap::IndexMap<String, Vec<ProjectRoot>> = Default::default();
        let seen = crate::extra_configs::label_snapshot();
        for (primary, nested) in projects_by_primary(dirs) {
            let label = project_label(&primary);
            if label.is_none() {
                registry.keep_unrouted(&ProjectRoot {
                    primary: primary.clone(),
                    subdir: PathBuf::new(),
                    label: String::new(),
                    nested: nested.clone(),
                });
            }
            for root in split_projects(primary, label, nested) {
                by_label.entry(root.label.clone()).or_default().push(root);
            }
        }

        for (label, members) in by_label {
            if members.len() > 1 && all_share_project_label(members.iter(), &label, &seen) {
                let (project, errors) = build_shared_project(&label, &members, worktree_dirs);
                registry.errors.extend(errors);
                registry.insert(label, project);
                continue;
            }

            let built: Vec<_> = members
                .into_iter()
                .map(|root| {
                    let worktrees = worktree_dirs(&root.primary);
                    let (project, errors) = build_project_hosts(&root, &worktrees);
                    (root, project, errors)
                })
                .collect();
            // A project with no daemon to route claims nothing, so it does not
            // stop the others from sharing the label. One registered as shared
            // stays in: the labels it contests are still contested.
            let joins = |root: &ProjectRoot, project: &ProjectHosts| {
                project.has_daemons()
                    || all_share_project_label(std::iter::once(root), &label, &seen)
            };
            let sharing: Vec<ProjectRoot> = built
                .iter()
                .filter(|(root, project, _)| joins(root, project))
                .map(|(root, _, _)| root.clone())
                .collect();
            if sharing.len() > 1 && all_share_project_label(sharing.iter(), &label, &seen) {
                for (_, project, errors) in built.iter().filter(|(r, p, _)| !joins(r, p)) {
                    registry.keep_declarations(project);
                    registry.errors.extend(errors.iter().cloned());
                }
                let (project, errors) = build_shared_project(&label, &sharing, worktree_dirs);
                registry.errors.extend(errors);
                registry.insert(label, project);
                continue;
            }

            let mut colliding = false;
            for (root, project, errors) in built {
                registry.errors.extend(errors);
                if let Some(existing) = registry.projects.get(&label)
                    && project.has_daemons()
                {
                    // A subdirectory is only a project because it was
                    // registered.
                    let registered = !root.subdir.as_os_str().is_empty()
                        || registered_label_at(&existing.primary.dir).is_some()
                        || registered_project_label(&root.primary).is_some();
                    registry.errors.push(project_label_collision_message(
                        &label,
                        &existing.primary.dir,
                        &join_subdir(&root.primary, &root.subdir),
                        registered,
                    ));
                    // Neither is routed: answering for one of them would serve
                    // the wrong project's daemons under a URL the other
                    // checkout advertises for itself.
                    colliding = true;
                    registry.keep_declarations(&project);
                    continue;
                }
                registry.insert(label.clone(), project);
            }
            if colliding && let Some(project) = registry.projects.remove(&label) {
                registry.keep_declarations(&project);
            }
        }

        registry
    }

    /// Add a project that has something to route.
    fn insert(&mut self, label: String, project: ProjectHosts) {
        // A directory with no routable daemon anywhere in it is not a project
        // worth a hostname; an ad-hoc daemon's working directory would
        // otherwise become an empty one.
        if project.has_daemons() {
            self.projects.insert(label, project);
        } else {
            self.keep_declarations(&project);
        }
    }

    /// Keep the declarations of a directory that gets no hostname at all.
    fn keep_unrouted(&mut self, root: &ProjectRoot) {
        let loaded = load_project(root, &worktree_dirs(&root.primary));
        self.keep_declarations(&loaded.project);
    }

    fn keep_declarations(&mut self, project: &ProjectHosts) {
        self.unrouted_declared
            .extend(project.checkouts().flat_map(|c| c.declared.iter().cloned()));
    }

    /// Whether more than one checkout across all known projects would run this
    /// daemon ID.
    ///
    /// A namespace comes from the checkout's own directory name or config, not
    /// from the project above it, so two unrelated projects that each have a
    /// `fix-1` worktree with an `api` daemon both produce `fix-1/api`. The
    /// state file holds one record per ID, so in that case a request has to be
    /// matched to the checkout it names, exactly as for two checkouts of one
    /// project.
    pub fn shares_daemon_id(&self, namespace: &str, daemon: &str) -> bool {
        self.projects
            .values()
            .flat_map(ProjectHosts::checkouts)
            .flat_map(|c| {
                let hosted = c.daemons.values().chain(c.unrouted());
                hosted
                    .map(|d| (&d.namespace, &d.name, &d.checkout_dir))
                    .chain(
                        c.declared
                            .iter()
                            .map(|d| (&d.namespace, &d.name, &d.checkout)),
                    )
            })
            .chain(
                self.unrouted_declared
                    .iter()
                    .map(|d| (&d.namespace, &d.name, &d.checkout)),
            )
            .filter(|(ns, name, _)| *ns == namespace && *name == daemon)
            .map(|(_, _, dir)| dir)
            .collect::<std::collections::HashSet<_>>()
            .len()
            > 1
    }

    /// How widely this daemon ID is declared, as a route of `checkout` sees it.
    ///
    /// Reads only what the registry already holds: the proxy asks on every
    /// request.
    pub fn id_use(&self, namespace: &str, daemon: &str, checkout: &Path) -> IdUse {
        let here = self
            .projects
            .values()
            .flat_map(ProjectHosts::checkouts)
            .flat_map(|c| c.declared.iter())
            .chain(&self.unrouted_declared)
            .filter(|d| d.namespace == namespace && d.name == daemon && d.checkout == checkout)
            .map(|d| &d.dir)
            .collect::<std::collections::HashSet<_>>()
            .len();
        if here > 1 {
            IdUse::SharedInCheckout
        } else if self.shares_daemon_id(namespace, daemon) {
            IdUse::Shared
        } else {
            IdUse::Unique
        }
    }

    /// Sorted project labels.
    pub fn project_labels(&self) -> Vec<String> {
        let mut labels: Vec<String> = self.projects.keys().cloned().collect();
        labels.sort();
        labels
    }

    /// Resolve a hostname's labels (the host with the TLD already stripped) and
    /// a request path.
    ///
    /// Resolution runs right to left: the last label must name a project, an
    /// optional worktree label follows, and the label before the daemon's is
    /// where extra leading labels become wildcard subdomains of the same
    /// daemon. A label that names both a worktree and a daemon is read as the
    /// worktree; the registry never lists such a daemon (see
    /// [`shadow_primary_daemons`]), so no surface advertises its URL.
    ///
    /// The path picks between daemons that share a label. A label in use never
    /// falls back to the `proxy = "@"` daemon, whatever the path.
    pub fn resolve(&self, subdomain: &str, path: &str, wildcard: bool) -> HostTarget {
        let labels: Vec<String> = subdomain
            .split('.')
            .map(|l| l.to_ascii_lowercase())
            .collect();
        let Some((project_label, rest)) = labels.split_last() else {
            return HostTarget::UnknownProject {
                known: self.project_labels(),
            };
        };
        let Some(project) = self.projects.get(project_label) else {
            return HostTarget::UnknownProject {
                known: self.project_labels(),
            };
        };
        if let Some(label) = rest.last()
            && project.rejected_worktrees.contains(label)
        {
            return HostTarget::UnknownDaemon {
                known: Vec::new(),
                project: project.label.clone(),
                worktree: Some(label.clone()),
            };
        }
        // A checkout's label directly left of the project consumes one label.
        // Without one, the primary checkout's own address is the project's.
        let (checkout, worktree, rest, named) = match rest.split_last() {
            Some((label, head)) if project.worktrees.contains_key(label) => {
                (&project.worktrees[label], Some(label.clone()), head, true)
            }
            Some((label, head)) if project.primary_label.as_ref() == Some(label) => {
                (&project.primary, None, head, true)
            }
            _ => (
                &project.primary,
                None,
                rest,
                project.primary_label.is_none(),
            ),
        };
        // The `proxy = "@"` daemons, when this is the checkout's own address.
        let apex = || match checkout.route(APEX_LABEL, path) {
            _ if !named => RouteMatch::Unclaimed,
            found => found,
        };

        let found = match rest.split_last() {
            None => match apex() {
                RouteMatch::Daemon(daemon, prefix) => Some((daemon, prefix)),
                RouteMatch::Contested(prefix) if !prefix.is_empty() => None,
                _ => {
                    return match worktree {
                        Some(worktree) => HostTarget::WorktreePage {
                            project: project.label.clone(),
                            worktree,
                        },
                        None => HostTarget::ProjectPage {
                            project: project.label.clone(),
                        },
                    };
                }
            },
            // `@` is a key, not a label a request can ask for.
            Some((daemon_label, extra)) if daemon_label != APEX_LABEL => {
                match checkout.route(daemon_label, path) {
                    RouteMatch::Daemon(daemon, prefix) => {
                        (extra.is_empty() || wildcard).then_some((daemon, prefix))
                    }
                    // An unclaimed name is a subdomain of the apex daemon.
                    RouteMatch::Unclaimed if wildcard => match apex() {
                        RouteMatch::Daemon(daemon, prefix) => Some((daemon, prefix)),
                        _ => None,
                    },
                    _ => None,
                }
            }
            Some(_) => match apex() {
                RouteMatch::Daemon(daemon, prefix) if wildcard => Some((daemon, prefix)),
                _ => None,
            },
        };

        match found {
            Some((daemon, prefix)) => HostTarget::Daemon {
                project: project.label.clone(),
                worktree,
                dir: daemon.checkout_dir.clone(),
                config_dir: daemon.config_dir.clone(),
                namespace: daemon.namespace.clone(),
                daemon: daemon.name.clone(),
                proxy_tls: daemon.proxy_tls,
                proxy_protocol: daemon.proxy_protocol,
                proxy_host_header: daemon.proxy_host_header,
                proxy_tls_port: daemon.proxy_tls_port,
                strip_prefix: if daemon.proxy_strip_prefix {
                    prefix.len()
                } else {
                    0
                },
            },
            None => HostTarget::UnknownDaemon {
                known: checkout
                    .labels()
                    .into_iter()
                    .filter(|l| split_route(l).0 != APEX_LABEL)
                    .collect(),
                project: project.label.clone(),
                worktree,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unsplit(primary: &Path, label: &str) -> ProjectRoot {
        ProjectRoot {
            primary: primary.to_path_buf(),
            subdir: PathBuf::new(),
            label: label.to_string(),
            nested: Vec::new(),
        }
    }

    fn apex_project(primary_label: Option<&str>) -> HostRegistry {
        let mut registry = HostRegistry::default();
        registry.projects.insert(
            "shop".to_string(),
            ProjectHosts {
                label: "shop".to_string(),
                primary: checkout("/shop", "shop", &[(APEX_LABEL, "app"), ("api", "api")]),
                primary_label: primary_label.map(str::to_string),
                worktrees: HashMap::from([(
                    "w1".to_string(),
                    checkout("/w1", "w1", &[(APEX_LABEL, "app"), ("api", "api")]),
                )]),
                rejected_worktrees: Vec::new(),
            },
        );
        registry
    }

    fn served(registry: &HostRegistry, host: &str, wildcard: bool) -> Option<(PathBuf, String)> {
        match registry.resolve(host, "/", wildcard) {
            HostTarget::Daemon { dir, daemon, .. } => Some((dir, daemon)),
            _ => None,
        }
    }

    fn at(dir: &str, daemon: &str) -> Option<(PathBuf, String)> {
        Some((PathBuf::from(dir), daemon.to_string()))
    }

    #[test]
    fn test_contested_label_does_not_fall_back_to_the_apex_daemon() {
        let mut registry = apex_project(None);
        let project = registry.projects.get_mut("shop").unwrap();
        project.primary.daemons.remove("api");
        project.primary.contested.push("api".to_string());

        assert_eq!(served(&registry, "api.shop", true), None);
        assert_eq!(served(&registry, "tenant.api.shop", true), None);
        assert_eq!(served(&registry, "tenant.shop", true), at("/shop", "app"));
    }

    #[test]
    fn test_apex_daemon_takes_the_checkout_address() {
        let registry = apex_project(None);
        assert_eq!(served(&registry, "shop", false), at("/shop", "app"));
        assert_eq!(served(&registry, "w1.shop", false), at("/w1", "app"));
        assert_eq!(served(&registry, "api.w1.shop", false), at("/w1", "api"));
        // `@` is a key, not a name a request can spell.
        assert_eq!(served(&registry, "@.shop", false), None);
        // Unclaimed subdomains belong to the apex daemon only with wildcards.
        assert_eq!(served(&registry, "acme.w1.shop", true), at("/w1", "app"));
        assert_eq!(served(&registry, "acme.shop", true), at("/shop", "app"));
        assert_eq!(served(&registry, "acme.w1.shop", false), None);
        assert!(matches!(
            registry.resolve("acme.shop", "/", false),
            HostTarget::UnknownDaemon { known, .. } if known == ["api"]
        ));
        let project = &registry.projects["shop"];
        assert_eq!(project.host(None, APEX_LABEL), "shop");
        assert_eq!(project.host(Some("w1"), APEX_LABEL), "w1.shop");
    }

    #[test]
    fn test_primary_label_names_the_primary_checkout() {
        let registry = apex_project(Some("main"));
        assert_eq!(served(&registry, "main.shop", false), at("/shop", "app"));
        assert_eq!(
            served(&registry, "api.main.shop", false),
            at("/shop", "api")
        );
        // The unlabeled daemon address keeps working.
        assert_eq!(served(&registry, "api.shop", false), at("/shop", "api"));
        // The project's own address goes back to the project page, and names
        // under it are not the labeled checkout's subdomains.
        assert!(matches!(
            registry.resolve("shop", "/", true),
            HostTarget::ProjectPage { .. }
        ));
        assert_eq!(served(&registry, "acme.shop", true), None);
        assert_eq!(
            served(&registry, "acme.main.shop", true),
            at("/shop", "app")
        );
        let project = &registry.projects["shop"];
        assert_eq!(project.host(None, APEX_LABEL), "main.shop");
        assert_eq!(project.host(None, "api"), "api.main.shop");
    }

    /// A project whose `pitchfork.toml` is `config`.
    fn project_with(config: &str) -> (tempfile::TempDir, PathBuf, HostRegistry) {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("shop");
        std::fs::create_dir_all(root.join(".git")).unwrap();
        std::fs::write(root.join("pitchfork.toml"), config).unwrap();
        let registry = HostRegistry::from_dirs(std::slice::from_ref(&root));
        (tmp, root, registry)
    }

    /// The daemon a request reaches and how much of its path is stripped.
    fn routed(registry: &HostRegistry, host: &str, path: &str) -> Option<(String, usize)> {
        match registry.resolve(host, path, true) {
            HostTarget::Daemon {
                daemon,
                strip_prefix,
                ..
            } => Some((daemon, strip_prefix)),
            _ => None,
        }
    }

    fn to(daemon: &str, strip: usize) -> Option<(String, usize)> {
        Some((daemon.to_string(), strip))
    }

    #[test]
    fn test_proxy_path_divides_a_label() {
        let (_tmp, root, registry) = project_with(
            "[daemons.front]\nrun = \"x\"\nport = 3000\nproxy = \"web\"\n\
             [daemons.api]\nrun = \"x\"\nport = 3001\nproxy = \"web\"\nproxy_path = \"/api/\"\n\
             [daemons.admin]\nrun = \"x\"\nport = 3002\nproxy = \"web\"\n\
             proxy_path = \"/api/admin\"\nproxy_strip_prefix = true\n",
        );
        assert!(registry.errors.is_empty(), "{:?}", registry.errors);
        for (path, expected) in [
            ("/", to("front", 0)),
            ("/api", to("api", 0)),
            ("/api/", to("api", 0)),
            ("/api/users", to("api", 0)),
            ("/api-v2", to("front", 0)),
            ("/API", to("front", 0)),
            ("/api/admin", to("admin", 10)),
            ("/api/admin/x", to("admin", 10)),
            ("/api/administrator", to("api", 0)),
        ] {
            assert_eq!(routed(&registry, "web.shop", path), expected, "{path}");
            // A wildcard subdomain is divided the same way.
            assert_eq!(routed(&registry, "t.web.shop", path), expected, "{path}");
        }

        let pt = PitchforkToml::all_merged_from(&root).unwrap();
        let id = DaemonId::new("shop", "api");
        let host = auto_host_for_daemon(&id, &pt.daemons[&id]).unwrap();
        assert_eq!(host, "web.shop/api");
        assert_eq!(split_route(&host), ("web.shop", "/api"));
    }

    #[test]
    fn test_proxy_path_at_the_checkout_address() {
        let (_tmp, _root, registry) = project_with(
            "[daemons.api]\nrun = \"x\"\nport = 3001\nproxy = \"@\"\nproxy_path = \"/api\"\n\
             [daemons.docs]\nrun = \"x\"\nport = 3002\nproxy_path = \"/docs\"\n",
        );
        assert_eq!(routed(&registry, "shop", "/api/x"), to("api", 0));
        assert_eq!(routed(&registry, "tenant.shop", "/api"), to("api", 0));
        // No daemon takes the rest, so it stays the project page's.
        assert!(matches!(
            registry.resolve("shop", "/", true),
            HostTarget::ProjectPage { .. }
        ));
        // `docs` is in use, so its other paths are not the apex daemon's.
        assert_eq!(routed(&registry, "docs.shop", "/docs"), to("docs", 0));
        assert_eq!(routed(&registry, "docs.shop", "/api"), None);
    }

    #[test]
    fn test_contested_proxy_path_does_not_fall_back() {
        let (_tmp, _root, registry) = project_with(
            "[daemons.front]\nrun = \"x\"\nport = 3000\nproxy = \"web\"\n\
             [daemons.a]\nrun = \"x\"\nport = 3001\nproxy = \"web\"\nproxy_path = \"/api\"\n\
             [daemons.b]\nrun = \"x\"\nport = 3002\nproxy = \"web\"\nproxy_path = \"/api/\"\n",
        );
        assert_eq!(registry.errors.len(), 1, "{:?}", registry.errors);
        assert!(registry.errors[0].contains("'web/api'"));
        assert_eq!(routed(&registry, "web.shop", "/api/x"), None);
        assert_eq!(routed(&registry, "web.shop", "/x"), to("front", 0));
    }

    #[test]
    fn test_proxy_path_is_dropped_under_a_passthrough_daemon() {
        let (_tmp, root, registry) = project_with(
            "[daemons.front]\nrun = \"x\"\nport = 3000\nproxy = \"web\"\n\
             proxy_tls = \"passthrough\"\n\
             [daemons.api]\nrun = \"x\"\nport = 3001\nproxy = \"web\"\nproxy_path = \"/api\"\n",
        );
        assert!(
            registry.errors.iter().any(|e| e.contains("cannot see")),
            "{:?}",
            registry.errors
        );
        assert_eq!(routed(&registry, "web.shop", "/"), to("front", 0));
        assert_eq!(routed(&registry, "web.shop", "/api"), None);
        let pt = PitchforkToml::all_merged_from(&root).unwrap();
        let id = DaemonId::new("shop", "api");
        assert_eq!(auto_host_for_daemon(&id, &pt.daemons[&id]), None);
    }

    #[test]
    fn test_nested_daemon_shares_a_root_label_by_path_only() {
        let (_tmp, root, _) = project_with(
            "[daemons.api]\nrun = \"x\"\nport = 3001\nproxy = \"web\"\nproxy_path = \"/api\"\n",
        );
        let app = root.join("app");
        std::fs::create_dir_all(&app).unwrap();
        let with_nested = |extra: &str| {
            let config =
                format!("[daemons.front]\nrun = \"x\"\nport = 3000\nproxy = \"web\"\n{extra}\n");
            std::fs::write(app.join("pitchfork.toml"), config).unwrap();
            HostRegistry::from_dirs(&[root.clone(), app.clone()])
        };

        let registry = with_nested("");
        assert!(registry.errors.is_empty(), "{:?}", registry.errors);
        assert_eq!(routed(&registry, "web.shop", "/"), to("front", 0));
        assert_eq!(routed(&registry, "web.shop", "/api"), to("api", 0));

        // Passthrough would take the root's path along with the hostname.
        let registry = with_nested("proxy_tls = \"passthrough\"");
        assert_eq!(registry.errors.len(), 1, "{:?}", registry.errors);
        assert_eq!(routed(&registry, "web.shop", "/"), None);
        assert_eq!(routed(&registry, "web.shop", "/api"), to("api", 0));
    }

    /// Both keys read from a real project, through to the advertised URL.
    #[test]
    fn test_apex_and_primary_label_from_config() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("shop");
        std::fs::create_dir_all(root.join(".git")).unwrap();
        std::fs::write(
            root.join("pitchfork.toml"),
            "primary_label = \"{{ worktree.name }}-main\"\n\
             [daemons.web]\nrun = \"server\"\nport = 3000\nproxy = \"@\"\n",
        )
        .unwrap();
        assert_eq!(primary_label(&root, &[]).as_deref(), Some("shop-main"));
        let registry = HostRegistry::from_dirs(std::slice::from_ref(&root));
        assert_eq!(
            registry.projects["shop"].primary_label.as_deref(),
            Some("shop-main")
        );
        assert_eq!(served(&registry, "shop-main.shop", false).unwrap().1, "web");
        let pt = PitchforkToml::all_merged_from(&root).unwrap();
        // The merge includes any global daemons, so ask for this project's ID.
        let id = DaemonId::new("shop", "web");
        let config = &pt.daemons[&id];
        assert_eq!(
            auto_host_for_daemon(&id, config).as_deref(),
            Some("shop-main.shop")
        );
    }

    /// The path as `detect_checkout` reports it: canonical, and without the
    /// `\\?\` verbatim prefix Windows canonicalization adds.
    fn canonical(path: &Path) -> PathBuf {
        dunce::simplified(&path.canonicalize().unwrap()).to_path_buf()
    }

    fn checkout(dir: &str, namespace: &str, daemons: &[(&str, &str)]) -> CheckoutHosts {
        CheckoutHosts {
            dir: PathBuf::from(dir),
            daemons: daemons
                .iter()
                .map(|(l, n)| {
                    (
                        l.to_string(),
                        DaemonHost {
                            checkout_dir: PathBuf::from(dir),
                            namespace: namespace.to_string(),
                            name: n.to_string(),
                            config_dir: PathBuf::from(dir),
                            proxy_tls: None,
                            proxy_protocol: None,
                            proxy_host_header: None,
                            proxy_tls_port: None,
                            proxy_strip_prefix: false,
                        },
                    )
                })
                .collect(),
            shadowed: Vec::new(),
            colliding: Vec::new(),
            declared: Vec::new(),
            contested: Vec::new(),
            other_dirs: Vec::new(),
        }
    }

    #[test]
    fn test_sanitize_label() {
        assert_eq!(sanitize_label("api").as_deref(), Some("api"));
        assert_eq!(sanitize_label("My App").as_deref(), Some("my-app"));
        assert_eq!(
            sanitize_label("feature/my_branch").as_deref(),
            Some("feature-my-branch")
        );
        assert_eq!(sanitize_label("--weird--").as_deref(), Some("weird"));
        assert_eq!(sanitize_label("café").as_deref(), Some("caf"));
        assert_eq!(sanitize_label("---"), None);
        assert_eq!(sanitize_label(""), None);
        assert_eq!(sanitize_label(&"a".repeat(80)).unwrap().len(), 63);
    }

    #[test]
    fn test_daemon_label_override_and_opt_out() {
        assert_eq!(daemon_label("api", None).as_deref(), Some("api"));
        assert_eq!(
            daemon_label("api", Some(&ProxyConfig::Enabled)).as_deref(),
            Some("api")
        );
        assert_eq!(
            daemon_label("api", Some(&ProxyConfig::Name("Web UI".into()))).as_deref(),
            Some("web-ui")
        );
        assert_eq!(daemon_label("api", Some(&ProxyConfig::Disabled)), None);
    }

    /// A primary checkout has a `.git` directory and no worktree label.
    #[test]
    fn test_detect_checkout_primary() {
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("my-repo");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        std::fs::create_dir_all(repo.join("sub/dir")).unwrap();

        let found = detect_checkout(&repo.join("sub/dir"));
        assert_eq!(found.primary, canonical(&repo));
        assert_eq!(found.worktree, None);
    }

    /// A linked worktree's `.git` file points into `<common>/worktrees/<name>`.
    #[test]
    fn test_detect_checkout_linked_worktree() {
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("my-repo");
        std::fs::create_dir_all(repo.join(".git/worktrees/fix-1")).unwrap();
        let wt = temp.path().join("fix-1");
        std::fs::create_dir_all(&wt).unwrap();
        std::fs::write(
            wt.join(".git"),
            format!("gitdir: {}\n", repo.join(".git/worktrees/fix-1").display()),
        )
        .unwrap();

        let found = detect_checkout(&wt);
        assert_eq!(found.primary, canonical(&repo));
        assert_eq!(found.worktree, Some(canonical(&wt)));
        assert_eq!(found.root(), canonical(&wt));
    }

    /// A working directory that no longer exists still belongs to the checkout
    /// above it, so a daemon whose directory was deleted keeps its hostname.
    #[test]
    fn test_checkout_root_of_missing_directory() {
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("my-repo");
        std::fs::create_dir_all(repo.join(".git")).unwrap();

        assert_eq!(
            checkout_root_of(&repo.join("gone/deeper")),
            canonical(&repo)
        );
    }

    /// The primary checkout read from a worktree's `gitdir:` pointer is spelled
    /// the same as the one found by walking into the primary directly, whatever
    /// alias the pointer took.
    #[cfg(unix)]
    #[test]
    fn test_detect_checkout_primary_spelling_matches_through_symlink() {
        use std::os::unix::fs::symlink;

        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("my-repo");
        let admin = repo.join(".git/worktrees/fix-1");
        std::fs::create_dir_all(&admin).unwrap();
        let wt = temp.path().join("fix-1");
        std::fs::create_dir_all(&wt).unwrap();

        // Point the worktree at the repository through a symlinked alias, the
        // way a checkout under a symlinked home directory would.
        let alias = temp.path().join("alias");
        symlink(&repo, &alias).unwrap();
        std::fs::write(
            wt.join(".git"),
            format!("gitdir: {}\n", alias.join(".git/worktrees/fix-1").display()),
        )
        .unwrap();

        assert_eq!(detect_checkout(&wt).primary, detect_checkout(&repo).primary);
        assert_eq!(detect_checkout(&wt).primary, canonical(&repo));
    }

    /// A bare repository has no working tree to be the project, so its linked
    /// worktrees stand alone rather than being grouped under the directory that
    /// happens to hold the bare repositories.
    #[test]
    fn test_detect_checkout_bare_repository_worktree() {
        let temp = tempfile::tempdir().unwrap();
        let bare = temp.path().join("my-repo.git");
        let admin = bare.join("worktrees/fix-1");
        std::fs::create_dir_all(&admin).unwrap();
        let wt = temp.path().join("fix-1");
        std::fs::create_dir_all(&wt).unwrap();
        std::fs::write(wt.join(".git"), format!("gitdir: {}\n", admin.display())).unwrap();

        let found = detect_checkout(&wt);
        assert_eq!(found.primary, canonical(&wt));
        assert_eq!(found.worktree, None);
    }

    /// A daemon declared in a global config has no project, so it gets no
    /// automatic hostname; the config directory is not one.
    #[test]
    fn test_auto_host_skips_global_config_daemons() {
        let config = PitchforkTomlDaemon {
            run: "server".into(),
            port: Some(crate::config_types::PortConfig {
                expect: vec![3000],
                ..Default::default()
            }),
            path: Some(crate::env::PITCHFORK_GLOBAL_CONFIG_USER.clone()),
            ..PitchforkTomlDaemon::default()
        };
        let id = DaemonId::try_new("global", "api").unwrap();
        assert_eq!(auto_host_for_daemon(&id, &config), None);
    }

    /// A checkout's label belongs to the daemon of that name in the checkout's
    /// own namespace, not to a same-named daemon of a project nested in it.
    #[test]
    fn test_routes_label_to_matches_namespace_and_name() {
        let hosts = checkout("/repo", "repo", &[("api", "api"), ("www", "web")]);
        let id = |ns: &str, name: &str| DaemonId::try_new(ns, name).unwrap();
        assert!(routes_label_to(
            &hosts,
            "api",
            &id("repo", "api"),
            Path::new("/repo")
        ));
        assert!(routes_label_to(
            &hosts,
            "www",
            &id("repo", "web"),
            Path::new("/repo")
        ));
        assert!(!routes_label_to(
            &hosts,
            "api",
            &id("frontend", "api"),
            Path::new("/repo")
        ));
        assert!(!routes_label_to(
            &hosts,
            "web",
            &id("repo", "web"),
            Path::new("/repo")
        ));
        assert!(!routes_label_to(
            &hosts,
            "api",
            &id("repo", "web"),
            Path::new("/repo")
        ));
    }

    /// A registered slug wins over the automatic hostname, because the proxy
    /// resolves slugs first.
    #[test]
    fn test_host_for_daemon_prefers_a_registered_slug() {
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("slug-repo");
        std::fs::create_dir_all(&repo).unwrap();
        write_config(&repo, &[("api", "")]);
        let (id, config) = daemon_config(&repo, "api");

        let empty = indexmap::IndexMap::new();
        assert_eq!(
            host_for_daemon(&id, Some(&config), &empty).as_deref(),
            Some("api.slug-repo")
        );

        // A slug registered for the same daemon replaces it, dots and all.
        let mut slugs = indexmap::IndexMap::new();
        slugs.insert(
            "myapp".to_string(),
            crate::pitchfork_toml::SlugEntry {
                dir: Some(repo.clone()),
                namespace: Some(id.namespace().to_string()),
                daemon: Some("api".to_string()),
                public_url: None,
            },
        );
        assert_eq!(
            host_for_daemon(&id, Some(&config), &slugs).as_deref(),
            Some("myapp")
        );
    }

    /// A `.git` file that is not a worktree pointer (a submodule) is its own
    /// checkout rather than a worktree of something else.
    #[test]
    fn test_detect_checkout_submodule_pointer() {
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("my-repo");
        std::fs::create_dir_all(repo.join(".git/modules/sub")).unwrap();
        let sub = repo.join("sub");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(sub.join(".git"), "gitdir: ../.git/modules/sub\n").unwrap();

        let found = detect_checkout(&sub);
        assert_eq!(found.primary, canonical(&sub));
        assert_eq!(found.worktree, None);
    }

    /// Without a `.git` anywhere above it, a directory is its own project.
    #[test]
    fn test_detect_checkout_without_git() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("plain");
        std::fs::create_dir_all(&dir).unwrap();

        let found = detect_checkout(&dir);
        assert_eq!(found.primary, canonical(&dir));
        assert_eq!(found.worktree, None);
    }

    fn registry() -> HostRegistry {
        let mut projects = HashMap::new();
        let mut worktrees = HashMap::new();
        worktrees.insert(
            "fix-1".to_string(),
            checkout("/repos/fix-1", "fix-1", &[("api", "api"), ("web", "web")]),
        );
        projects.insert(
            "myproj".to_string(),
            ProjectHosts {
                primary_label: None,
                label: "myproj".to_string(),
                primary: checkout("/repos/myproj", "myproj", &[("api", "api")]),
                worktrees,
                rejected_worktrees: Vec::new(),
            },
        );
        HostRegistry {
            projects,
            errors: vec![],
            unrouted_declared: Vec::new(),
        }
    }

    /// The registry captures each daemon's TLS settings while it reads the
    /// checkout's config, so routing never has to read it again and cannot
    /// disagree with the hostname it built.
    #[test]
    fn test_checkout_hosts_capture_proxy_tls() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("tlsproj");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::write(
            project.join("pitchfork.toml"),
            "[daemons.secure]\nrun = \"serve\"\nport = [8443, 9443]\n\
             proxy_tls = \"passthrough\"\nproxy_tls_port = 9443\n\
             [daemons.plain]\nrun = \"serve\"\nport = 8080\n",
        )
        .unwrap();

        let (hosts, errors) =
            CheckoutHosts::load(&project, Path::new(""), &[]).expect("checkout loads");
        assert!(errors.is_empty(), "{errors:?}");

        let secure = hosts.daemons.get("secure").expect("secure is routable");
        assert_eq!(secure.name, "secure");
        assert_eq!(
            secure.proxy_tls,
            Some(crate::config_types::ProxyTlsMode::Passthrough)
        );
        assert_eq!(secure.proxy_tls_port, Some(9443));

        let plain = hosts.daemons.get("plain").expect("plain is routable");
        assert_eq!(plain.proxy_tls, None);
        assert_eq!(plain.proxy_tls_port, None);
    }

    #[test]
    fn test_resolve_primary_checkout_daemon() {
        let target = registry().resolve("api.myproj", "/", true);
        assert_eq!(
            target,
            HostTarget::Daemon {
                project: "myproj".into(),
                worktree: None,
                dir: PathBuf::from("/repos/myproj"),
                config_dir: PathBuf::from("/repos/myproj"),
                namespace: "myproj".into(),
                daemon: "api".into(),
                proxy_tls: None,
                proxy_protocol: None,
                proxy_host_header: None,
                proxy_tls_port: None,
                strip_prefix: 0,
            }
        );
    }

    #[test]
    fn test_resolve_worktree_daemon() {
        let target = registry().resolve("web.fix-1.myproj", "/", true);
        assert_eq!(
            target,
            HostTarget::Daemon {
                project: "myproj".into(),
                worktree: Some("fix-1".into()),
                dir: PathBuf::from("/repos/fix-1"),
                config_dir: PathBuf::from("/repos/fix-1"),
                namespace: "fix-1".into(),
                daemon: "web".into(),
                proxy_tls: None,
                proxy_protocol: None,
                proxy_host_header: None,
                proxy_tls_port: None,
                strip_prefix: 0,
            }
        );
    }

    #[test]
    fn test_resolve_is_case_insensitive() {
        assert!(matches!(
            registry().resolve("API.MyProj", "/", true),
            HostTarget::Daemon { .. }
        ));
    }

    /// Project and stack pages are reserved: they never resolve to a daemon.
    #[test]
    fn test_resolve_reserved_pages() {
        assert_eq!(
            registry().resolve("myproj", "/", true),
            HostTarget::ProjectPage {
                project: "myproj".into()
            }
        );
        assert_eq!(
            registry().resolve("fix-1.myproj", "/", true),
            HostTarget::WorktreePage {
                project: "myproj".into(),
                worktree: "fix-1".into(),
            }
        );
    }

    /// When a worktree label equals a daemon name, the worktree wins: the
    /// worktree is consumed first, so `api.myproj` is that stack's page and
    /// the primary checkout's `api` daemon is unreachable under that spelling.
    #[test]
    fn test_resolve_worktree_beats_daemon_of_same_name() {
        let mut reg = registry();
        // A worktree whose label is also a daemon name of the primary checkout.
        reg.projects.get_mut("myproj").unwrap().worktrees.insert(
            "api".to_string(),
            checkout("/repos/api-wt", "api-wt", &[("api", "api")]),
        );
        assert_eq!(
            reg.resolve("api.myproj", "/", true),
            HostTarget::WorktreePage {
                project: "myproj".into(),
                worktree: "api".into(),
            }
        );
        // The daemon inside that worktree is still reachable.
        assert!(matches!(
            reg.resolve("api.api.myproj", "/", true),
            HostTarget::Daemon { .. }
        ));
    }

    #[test]
    fn test_resolve_wildcard_subdomain() {
        let target = registry().resolve("tenant.api.myproj", "/", true);
        assert!(matches!(target, HostTarget::Daemon { daemon, .. } if daemon == "api"));
        // Wildcards off: the extra label is not a daemon of its own.
        assert!(matches!(
            registry().resolve("tenant.api.myproj", "/", false),
            HostTarget::UnknownDaemon { .. }
        ));
    }

    #[test]
    fn test_resolve_unknown_names() {
        assert_eq!(
            registry().resolve("api.other", "/", true),
            HostTarget::UnknownProject {
                known: vec!["myproj".to_string()]
            }
        );
        assert_eq!(
            registry().resolve("nope.myproj", "/", true),
            HostTarget::UnknownDaemon {
                project: "myproj".into(),
                worktree: None,
                known: vec!["api".to_string()],
            }
        );
    }

    /// Build a primary checkout and a linked worktree of it on disk, with the
    /// same pair of pointers real `git worktree add` writes.
    fn git_project(temp: &Path, name: &str, worktree: &str) -> (PathBuf, PathBuf) {
        let repo = temp.join(name);
        let admin = repo.join(format!(".git/worktrees/{worktree}"));
        std::fs::create_dir_all(&admin).unwrap();
        let wt = temp.join(worktree);
        std::fs::create_dir_all(&wt).unwrap();
        std::fs::write(wt.join(".git"), format!("gitdir: {}\n", admin.display())).unwrap();
        std::fs::write(
            admin.join("gitdir"),
            format!("{}\n", wt.join(".git").display()),
        )
        .unwrap();
        std::fs::write(admin.join("commondir"), "../..\n").unwrap();
        (repo, wt)
    }

    /// Without an explicit namespace the project label is the primary
    /// checkout's directory name, sanitized.
    #[test]
    fn test_project_label_from_directory_name() {
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("My App");
        std::fs::create_dir_all(&repo).unwrap();
        assert_eq!(project_label(&repo).as_deref(), Some("my-app"));
    }

    /// Registry label, then explicit namespace, then the directory name.
    #[test]
    fn test_pick_project_label_precedence() {
        let repo = Path::new("/work/Shop Repo");
        let ns = Some("shop-528f92b13a6784f0");
        assert_eq!(
            pick_project_label(repo, Some("shop"), ns).as_deref(),
            Some("shop")
        );
        assert_eq!(
            pick_project_label(repo, None, ns).as_deref(),
            Some("shop-528f92b13a6784f0")
        );
        assert_eq!(
            pick_project_label(repo, None, None).as_deref(),
            Some("shop-repo")
        );
        // An unusable registered label falls through instead of hiding the project.
        assert_eq!(
            pick_project_label(repo, Some("---"), ns).as_deref(),
            Some("shop-528f92b13a6784f0")
        );
    }

    #[test]
    fn test_validate_registered_label() {
        assert!(validate_registered_label("shop").is_ok());
        assert!(validate_registered_label("my-shop-2").is_ok());
        assert!(validate_registered_label(&"a".repeat(63)).is_ok());
        for bad in [
            "Shop", "my_shop", "-shop", "shop-", "a--b", "a.b", "", "---",
        ] {
            assert!(validate_registered_label(bad).is_err(), "{bad:?}");
        }
        let long = validate_registered_label(&"a".repeat(64)).unwrap_err();
        assert!(long.contains("63"), "{long}");
        let hint = validate_registered_label("My Shop").unwrap_err();
        assert!(hint.contains("'my-shop'"), "{hint}");
    }

    /// A project that declares a namespace uses that name instead.
    #[test]
    fn test_project_label_from_explicit_namespace() {
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("checkout-dir");
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::write(repo.join("pitchfork.toml"), "namespace = \"storefront\"\n").unwrap();
        assert_eq!(project_label(&repo).as_deref(), Some("storefront"));
    }

    /// Write a `pitchfork.toml` with one daemon per entry, each with a port.
    fn write_config(dir: &Path, daemons: &[(&str, &str)]) {
        let body: String = daemons
            .iter()
            .enumerate()
            .map(|(i, (name, extra))| {
                format!(
                    "[daemons.{name}]\nrun = \"server\"\nport = {}\n{extra}\n",
                    3000 + i
                )
            })
            .collect();
        std::fs::write(dir.join("pitchfork.toml"), body).unwrap();
    }

    /// The daemon config as the merged config holds it, anchored at `dir`.
    fn daemon_config(dir: &Path, name: &str) -> (DaemonId, PitchforkTomlDaemon) {
        let pt = PitchforkToml::all_merged_from(dir).unwrap();
        let (id, config) = pt
            .daemons
            .iter()
            .find(|(id, _)| id.name() == name)
            .unwrap_or_else(|| panic!("no daemon '{name}' in {}", dir.display()));
        (id.clone(), config.clone())
    }

    /// A daemon in the primary checkout omits the worktree label; the same
    /// daemon in a linked worktree carries it.
    #[test]
    fn test_auto_host_primary_and_worktree() {
        let temp = tempfile::tempdir().unwrap();
        let (repo, wt) = git_project(temp.path(), "my-repo", "fix-1");
        write_config(&repo, &[("api", "")]);
        write_config(&wt, &[("api", "")]);

        let (id, config) = daemon_config(&repo, "api");
        assert_eq!(
            auto_host_for_daemon(&id, &config).as_deref(),
            Some("api.my-repo")
        );

        let (wt_id, wt_config) = daemon_config(&wt, "api");
        assert_eq!(
            auto_host_for_daemon(&wt_id, &wt_config).as_deref(),
            Some("api.fix-1.my-repo")
        );
    }

    /// A project whose config lives in a subdirectory (`app/pitchfork.toml`)
    /// with nothing at the checkout root gets the checkout's hostnames, in
    /// the primary checkout and in every worktree, whichever of them made the
    /// subdirectory known.
    #[test]
    fn test_project_in_subdirectory_routes_in_every_checkout() {
        let temp = tempfile::tempdir().unwrap();
        let (repo, wt) = git_project(temp.path(), "sub", "sub-feature-a");
        for checkout in [&repo, &wt] {
            std::fs::create_dir_all(checkout.join("app")).unwrap();
            write_config(&checkout.join("app"), &[("web", "")]);
        }

        let (id, config) = daemon_config(&repo.join("app"), "web");
        assert_eq!(
            auto_host_for_daemon(&id, &config).as_deref(),
            Some("web.sub")
        );
        let (wt_id, wt_config) = daemon_config(&wt.join("app"), "web");
        assert_ne!(id, wt_id);
        assert_eq!(
            auto_host_for_daemon(&wt_id, &wt_config).as_deref(),
            Some("web.sub-feature-a.sub")
        );

        // Knowing the worktree's subdirectory is enough for both checkouts.
        let registry = HostRegistry::from_dirs(&[wt.join("app")]);
        assert!(registry.errors.is_empty(), "{:?}", registry.errors);
        for (host, checkout, id) in [
            ("web.sub", &repo, &id),
            ("web.sub-feature-a.sub", &wt, &wt_id),
        ] {
            match registry.resolve(host, "/", true) {
                HostTarget::Daemon {
                    dir,
                    config_dir,
                    namespace,
                    daemon,
                    ..
                } => {
                    assert_eq!(dir, canonical(checkout), "{host}");
                    assert_eq!(config_dir, canonical(&checkout.join("app")), "{host}");
                    assert_eq!(namespace, id.namespace(), "{host}");
                    assert_eq!(daemon, "web", "{host}");
                }
                other => panic!("{host} resolved to {other:?}"),
            }
        }
        assert_eq!(
            registry.resolve("sub", "/", true),
            HostTarget::ProjectPage {
                project: "sub".into()
            }
        );
    }

    /// A label the checkout root's config uses stays the root's; a nested
    /// project's daemons take only the labels left free, and the shadowed one
    /// is reported rather than silently missing.
    #[test]
    fn test_root_daemon_keeps_its_label_over_a_nested_project() {
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("monorepo");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        std::fs::create_dir_all(repo.join("frontend")).unwrap();
        write_config(&repo, &[("api", "")]);
        write_config(&repo.join("frontend"), &[("api", ""), ("web", "")]);

        let registry = HostRegistry::from_dirs(&[repo.clone(), repo.join("frontend")]);
        let resolved = |host: &str| match registry.resolve(host, "/", true) {
            HostTarget::Daemon {
                namespace, daemon, ..
            } => format!("{namespace}/{daemon}"),
            other => panic!("{host} resolved to {other:?}"),
        };
        assert_eq!(resolved("api.monorepo"), "monorepo/api");
        assert_eq!(resolved("web.monorepo"), "frontend/web");
        assert_eq!(registry.errors.len(), 1, "{:?}", registry.errors);
        assert!(
            registry.errors[0].contains("'frontend/api'"),
            "{}",
            registry.errors[0]
        );

        // The merged config from `frontend/` holds the root's `api` as well.
        let pt = PitchforkToml::all_merged_from(&repo.join("frontend")).unwrap();
        let api = DaemonId::try_new("frontend", "api").unwrap();
        assert_eq!(auto_host_for_daemon(&api, &pt.daemons[&api]), None);
        let (web, web_config) = daemon_config(&repo.join("frontend"), "web");
        assert_eq!(
            auto_host_for_daemon(&web, &web_config).as_deref(),
            Some("web.monorepo")
        );
    }

    /// Two nested projects that claim one label both lose it, as two daemons
    /// of one config do.
    #[test]
    fn test_nested_projects_sharing_a_label_route_neither() {
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("shop");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        for sub in ["a", "b"] {
            std::fs::create_dir_all(repo.join(sub)).unwrap();
        }
        write_config(&repo.join("a"), &[("web", ""), ("api", "")]);
        write_config(&repo.join("b"), &[("web", "")]);

        let registry = HostRegistry::from_dirs(&[repo.join("b"), repo.join("a")]);
        assert_eq!(registry.projects["shop"].primary.labels(), vec!["api"]);
        assert_eq!(registry.errors.len(), 1, "{:?}", registry.errors);
        assert!(
            registry.errors[0].contains("'a/web'") && registry.errors[0].contains("'b/web'"),
            "{}",
            registry.errors[0]
        );
    }

    /// A label two daemons of one subdirectory contest stays unrouted, rather
    /// than passing to a third daemon in another subdirectory.
    #[test]
    fn test_label_contested_in_one_subdirectory_stays_blocked() {
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("shop");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        for sub in ["a", "b"] {
            std::fs::create_dir_all(repo.join(sub)).unwrap();
        }
        write_config(
            &repo.join("a"),
            &[("one", "proxy = \"web\""), ("two", "proxy = \"web\"")],
        );
        write_config(&repo.join("b"), &[("web", ""), ("api", "")]);

        let registry = HostRegistry::from_dirs(&[repo.join("a"), repo.join("b")]);
        assert_eq!(registry.projects["shop"].primary.labels(), vec!["api"]);
        assert_eq!(registry.errors.len(), 2, "{:?}", registry.errors);
        assert!(
            registry.errors.iter().any(|e| e.contains("'b/web'")),
            "{:?}",
            registry.errors
        );
    }

    /// A label contested inside a subdirectory leaves the root's daemon of
    /// that label alone, and takes it from an earlier subdirectory with a
    /// reported conflict rather than silently.
    #[test]
    fn test_label_contested_in_a_later_subdirectory() {
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("shop");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        for sub in ["a", "b"] {
            std::fs::create_dir_all(repo.join(sub)).unwrap();
        }
        write_config(&repo, &[("api", "")]);
        write_config(&repo.join("a"), &[("web", "")]);
        write_config(
            &repo.join("b"),
            &[
                ("one", "proxy = \"web\""),
                ("two", "proxy = \"web\""),
                ("three", "proxy = \"api\""),
                ("four", "proxy = \"api\""),
            ],
        );

        let registry = HostRegistry::from_dirs(&[repo.clone(), repo.join("a"), repo.join("b")]);
        let primary = &registry.projects["shop"].primary;
        assert_eq!(primary.labels(), vec!["api"]);
        assert_eq!(primary.daemons["api"].namespace, "shop");
        assert!(
            registry.errors.iter().any(|e| e.contains("'a/web'")),
            "{:?}",
            registry.errors
        );
    }

    /// A daemon ID declared in two subdirectories loses every hostname even
    /// when one copy's label went to the root, since that copy can still be
    /// the one running.
    #[test]
    fn test_daemon_id_shared_with_a_shadowed_copy_routes_neither() {
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("shop");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        write_config(&repo, &[("api", "")]);
        for (sub, label) in [("a", "left"), ("b", "api")] {
            std::fs::create_dir_all(repo.join(sub)).unwrap();
            std::fs::write(
                repo.join(sub).join("pitchfork.toml"),
                format!(
                    "namespace = \"shared\"\n[daemons.web]\nrun = \"server\"\nport = 3000\n\
                     proxy = \"{label}\"\n"
                ),
            )
            .unwrap();
        }

        let registry = HostRegistry::from_dirs(&[repo.clone(), repo.join("a"), repo.join("b")]);
        let primary = &registry.projects["shop"].primary;
        assert_eq!(primary.labels(), vec!["api"]);
        assert_eq!(primary.daemons["api"].namespace, "shop");
        assert!(
            registry.errors.iter().any(|e| e.contains("'shared/web'")),
            "{:?}",
            registry.errors
        );
    }

    /// A primary checkout whose config cannot be read routes nothing itself,
    /// but its healthy worktrees keep their hostnames.
    #[test]
    fn test_unreadable_primary_keeps_healthy_worktree_routes() {
        let temp = tempfile::tempdir().unwrap();
        let (repo, wt) = git_project(temp.path(), "shop", "fix-1");
        for checkout in [&repo, &wt] {
            std::fs::create_dir_all(checkout.join("app")).unwrap();
        }
        std::fs::write(repo.join("app/pitchfork.toml"), "this is not toml = [\n").unwrap();
        write_config(&wt.join("app"), &[("web", "")]);

        let registry = HostRegistry::from_dirs(&[wt.join("app")]);
        assert!(registry.projects["shop"].primary.daemons.is_empty());
        assert!(
            matches!(
                registry.resolve("web.fix-1.shop", "/", true),
                HostTarget::Daemon { ref dir, .. } if *dir == canonical(&wt)
            ),
            "{:?}",
            registry.resolve("web.fix-1.shop", "/", true)
        );
        let (id, config) = daemon_config(&wt.join("app"), "web");
        assert_eq!(
            auto_host_for_daemon(&id, &config).as_deref(),
            Some("web.fix-1.shop")
        );
    }

    /// A record is matched to a route by the checkout and the project
    /// directory that declared it, with the working directory as the
    /// fallback for older records.
    #[test]
    fn test_id_use_sees_both_directories_of_a_loaded_checkout() {
        let temp = tempfile::tempdir().unwrap();
        let (repo, _) = git_project(temp.path(), "shop", "fix-1");
        let dirs = [repo.join("a"), repo.join("b")];
        for dir in &dirs {
            std::fs::create_dir_all(dir).unwrap();
            std::fs::write(
                dir.join("pitchfork.toml"),
                "namespace = \"twice\"\n[daemons.api]\nrun = \"server\"\nport = 3000\n",
            )
            .unwrap();
        }
        let registry = HostRegistry::from_dirs(&dirs);
        assert_eq!(
            registry.id_use("twice", "api", &canonical(&repo)),
            IdUse::SharedInCheckout
        );
    }

    #[test]
    fn test_idle_member_claims_no_primary_label_or_worktree() {
        let temp = tempfile::tempdir().unwrap();
        let (api, _) = git_project(temp.path(), "api", "fix-api");
        let (tools, _) = git_project(temp.path(), "tools", "fix-tools");
        std::fs::write(
            api.join("pitchfork.toml"),
            "primary_label = \"main\"\n[daemons.api]\nrun = \"server\"\nport = 3000\n",
        )
        .unwrap();
        std::fs::write(
            tools.join("pitchfork.toml"),
            "primary_label = \"other\"\n[daemons.lint]\nrun = \"lint\"\n",
        )
        .unwrap();
        let members = [
            unsplit(&canonical(&api), "shop"),
            unsplit(&canonical(&tools), "shop"),
        ];
        let (project, errors) = build_shared_project("shop", &members, worktree_dirs);
        assert_eq!(project.primary_label.as_deref(), Some("main"), "{errors:?}");
        assert_eq!(project.worktree_labels(), ["fix-api"]);

        // A directory whose daemons all lost their label still claims its
        // names.
        std::fs::write(
            tools.join("pitchfork.toml"),
            "primary_label = \"other\"\n\
             [daemons.lint]\nrun = \"lint\"\nport = 3001\nproxy = \"web\"\n\
             [daemons.test]\nrun = \"test\"\nport = 3002\nproxy = \"web\"\n",
        )
        .unwrap();
        let (project, errors) = build_shared_project("shop", &members, worktree_dirs);
        assert_eq!(project.primary_label, None, "{errors:?}");
        assert_eq!(project.worktree_labels(), ["fix-api", "fix-tools"]);
        std::fs::write(
            tools.join("pitchfork.toml"),
            "primary_label = \"other\"\n[daemons.lint]\nrun = \"lint\"\n",
        )
        .unwrap();

        // Not even where the members with daemons leave it unset.
        std::fs::write(
            api.join("pitchfork.toml"),
            "[daemons.api]\nrun = \"server\"\nport = 3000\n",
        )
        .unwrap();
        let (project, errors) = build_shared_project("shop", &members, worktree_dirs);
        assert_eq!(project.primary_label, None, "{errors:?}");
    }

    #[test]
    fn test_record_serves_route() {
        let temp = tempfile::tempdir().unwrap();
        let (repo, wt) = git_project(temp.path(), "shop", "fix-1");
        for dir in [repo.join("a"), repo.join("b"), wt.join("a")] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let elsewhere = temp.path().join("elsewhere");
        std::fs::create_dir_all(&elsewhere).unwrap();
        let (repo_root, wt_root) = (canonical(&repo), canonical(&wt));
        let wt_a = canonical(&wt.join("a"));
        let serves = |declaring: Option<&Path>, working: Option<&Path>, shared: bool| {
            let id_use = if shared { IdUse::Shared } else { IdUse::Unique };
            record_serves_route(declaring, working, &wt_root, &wt_a, id_use)
        };
        // Two directories of this checkout declare the ID, so an older record
        // cannot say which of them it runs.
        let in_checkout = |declaring: Option<&Path>| {
            record_serves_route(
                declaring,
                Some(&wt.join("a")),
                &wt_root,
                &wt_a,
                IdUse::SharedInCheckout,
            )
        };
        assert!(!in_checkout(None));
        assert!(in_checkout(Some(&wt.join("a"))));
        let mut registry = HostRegistry::default();
        for dir in [wt.join("a"), wt.join("b")] {
            std::fs::create_dir_all(&dir).unwrap();
            registry.unrouted_declared.push(Declaration {
                namespace: "ns".into(),
                name: "api".into(),
                checkout: wt_root.clone(),
                dir: canonical(&dir),
            });
        }
        assert_eq!(
            registry.id_use("ns", "api", &wt_root),
            IdUse::SharedInCheckout
        );
        registry.unrouted_declared.push(Declaration {
            namespace: "ns".into(),
            name: "api".into(),
            checkout: repo_root.clone(),
            dir: repo_root.join("a"),
        });
        assert_eq!(registry.id_use("ns", "api", &repo_root), IdUse::Shared);
        assert_eq!(registry.id_use("ns", "web", &wt_root), IdUse::Unique);

        // Declared by this route's own directory.
        assert!(serves(Some(&wt.join("a")), None, true));
        assert!(serves(Some(&wt.join("a")), Some(&repo), false));
        // Declared by another checkout of the project, shared or not.
        assert!(!serves(Some(&repo.join("a")), None, true));
        assert!(!serves(Some(&repo.join("a")), None, false));
        // Declared by another subdirectory of this checkout.
        let other_sub = canonical(&repo.join("b"));
        assert!(!record_serves_route(
            Some(&repo.join("a")),
            None,
            &repo_root,
            &other_sub,
            IdUse::Unique
        ));
        // Declared by an unrelated checkout, shared or not: that checkout's
        // config may just have become unreadable.
        let other = temp.path().join("other");
        std::fs::create_dir_all(other.join(".git")).unwrap();
        assert!(!serves(Some(&other), Some(&wt.join("a")), false));
        assert!(!serves(Some(&other), None, true));
        // An older record: the working directory decides.
        assert!(serves(None, Some(&wt.join("a")), true));
        assert!(!serves(None, Some(&repo.join("a")), false));
        assert!(serves(None, Some(&elsewhere), false));
        assert!(!serves(None, Some(&elsewhere), true));
        // A declaring config above every checkout falls back to `dir`.
        assert!(serves(Some(temp.path()), Some(&wt.join("a")), true));
        assert!(serves(None, None, false));
        assert!(!serves(None, None, true));
    }

    /// The refusal names the declaring directories, and blames a shared
    /// namespace only when two checkouts are involved.
    #[test]
    fn test_other_copy_message() {
        let temp = tempfile::tempdir().unwrap();
        let (repo, wt) = git_project(temp.path(), "shop", "fix-1");
        for dir in [repo.join("a"), repo.join("b"), wt.join("a")] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let repo_root = canonical(&repo);
        let message = |declaring: Option<&Path>, checkout: &Path, config_dir: &Path| {
            other_copy_message(
                "web.shop.localhost",
                declaring,
                Some(&repo.join("a")),
                checkout,
                config_dir,
                "shared",
                "web",
            )
        };

        let same = message(Some(&repo.join("b")), &repo_root, &repo.join("a"));
        assert!(
            same.contains(&repo.join("a").display().to_string()),
            "{same}"
        );
        assert!(
            same.contains(&repo.join("b").display().to_string()),
            "{same}"
        );
        assert!(same.contains("Both directories of this checkout"), "{same}");
        assert!(!same.contains("share the namespace"), "{same}");

        let other = message(Some(&wt.join("a")), &repo_root, &repo.join("a"));
        assert!(
            other.contains(&wt.join("a").display().to_string()),
            "{other}"
        );
        assert!(other.contains("share the namespace 'shared'"), "{other}");

        // An older record has only its working directory to name.
        let older = message(None, &canonical(&wt), &wt.join("a"));
        assert!(
            older.contains(&format!("running from {}", repo.join("a").display())),
            "{older}"
        );
    }

    /// A worktree with no project config at all does not take its label away
    /// from a worktree whose subdirectory config routes it.
    #[test]
    fn test_unconfigured_worktree_does_not_collide_with_a_configured_one() {
        let temp = tempfile::tempdir().unwrap();
        let (repo, good) = git_project(temp.path(), "shop", "fix-1");
        let (_, _empty) = git_project(temp.path(), "shop", "fix.1");
        std::fs::create_dir_all(good.join("app")).unwrap();
        write_config(&good.join("app"), &[("web", "")]);

        let registry = HostRegistry::from_dirs(&[good.join("app")]);
        assert_eq!(
            registry.projects["shop"].worktree_labels(),
            vec!["fix-1".to_string()]
        );
        assert!(registry.errors.is_empty(), "{:?}", registry.errors);
        assert!(
            matches!(
                registry.resolve("web.fix-1.shop", "/", true),
                HostTarget::Daemon { ref dir, .. } if *dir == canonical(&good)
            ),
            "{:?}",
            registry.resolve("web.fix-1.shop", "/", true)
        );
        let _ = repo;
    }

    /// A worktree nested inside its primary checkout sees the primary's
    /// config above it, but that config is not its own: it gets none of the
    /// primary's daemons and does not take a configured worktree's label.
    #[test]
    fn test_worktree_inside_the_primary_does_not_inherit_its_config() {
        let temp = tempfile::tempdir().unwrap();
        let (repo, good) = git_project(temp.path(), "shop", "fix-1");
        write_config(&repo, &[("api", "")]);
        std::fs::create_dir_all(repo.join("app")).unwrap();
        write_config(&repo.join("app"), &[("web", "")]);
        std::fs::create_dir_all(good.join("app")).unwrap();
        write_config(&good.join("app"), &[("web", "")]);
        // `shop/.worktrees/fix.1`, labelled `fix-1` too, with no config.
        let admin = repo.join(".git/worktrees/fix.1");
        std::fs::create_dir_all(&admin).unwrap();
        let nested = repo.join(".worktrees/fix.1");
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::write(
            nested.join(".git"),
            format!("gitdir: {}\n", admin.display()),
        )
        .unwrap();
        std::fs::write(
            admin.join("gitdir"),
            format!("{}\n", nested.join(".git").display()),
        )
        .unwrap();
        std::fs::write(admin.join("commondir"), "../..\n").unwrap();

        let registry = HostRegistry::from_dirs(&[repo.join("app")]);
        assert_eq!(
            registry.projects["shop"].worktree_labels(),
            vec!["fix-1".to_string()]
        );
        assert!(registry.errors.is_empty(), "{:?}", registry.errors);
        assert!(
            matches!(
                registry.resolve("web.fix-1.shop", "/", true),
                HostTarget::Daemon { ref dir, .. } if *dir == canonical(&good)
            ),
            "{:?}",
            registry.resolve("web.fix-1.shop", "/", true)
        );

        // With no subdirectory known, the nested worktree is listed but routes
        // none of the primary's daemons.
        std::fs::remove_dir_all(&good).unwrap();
        std::fs::remove_dir_all(repo.join(".git/worktrees/fix-1")).unwrap();
        let (project, errors) =
            build_project_hosts(&unsplit(&repo, "shop"), std::slice::from_ref(&nested));
        assert!(errors.is_empty(), "{errors:?}");
        assert!(project.worktrees["fix-1"].daemons.is_empty());
    }

    /// A worktree whose config cannot be read is left out, rather than
    /// colliding with a healthy worktree's label and taking it down too.
    #[test]
    fn test_unreadable_worktree_does_not_collide_with_a_healthy_one() {
        let temp = tempfile::tempdir().unwrap();
        let (repo, good) = git_project(temp.path(), "shop", "fix-1");
        // A second worktree whose directory name gives the same label.
        let (_, bad) = git_project(temp.path(), "shop", "fix.1");
        write_config(&repo, &[("api", "")]);
        write_config(&good, &[("api", "")]);
        std::fs::write(bad.join("pitchfork.toml"), "this is not toml = [\n").unwrap();

        let registry = HostRegistry::from_dirs(std::slice::from_ref(&repo));
        assert_eq!(
            registry.projects["shop"].worktree_labels(),
            vec!["fix-1".to_string()]
        );
        assert!(
            matches!(
                registry.resolve("api.fix-1.shop", "/", true),
                HostTarget::Daemon { ref dir, .. } if *dir == canonical(&good)
            ),
            "{:?}",
            registry.resolve("api.fix-1.shop", "/", true)
        );
    }

    /// A label two of the root's daemons contest routes nowhere, and a
    /// subdirectory's daemon does not take it over.
    #[test]
    fn test_label_contested_at_the_root_is_not_taken_by_a_subdirectory() {
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("shop");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        std::fs::create_dir_all(repo.join("app")).unwrap();
        write_config(&repo, &[("foo_bar", ""), ("foo-bar", ""), ("api", "")]);
        write_config(&repo.join("app"), &[("foo-bar", ""), ("web", "")]);

        let registry = HostRegistry::from_dirs(&[repo.clone(), repo.join("app")]);
        assert_eq!(
            registry.projects["shop"].primary.labels(),
            vec!["api", "web"]
        );
        assert!(
            registry.errors.iter().any(|e| e.contains("'app/foo-bar'")),
            "{:?}",
            registry.errors
        );
    }

    /// Directories sharing a label form one project: each daemon routes to its
    /// own directory, and same-named worktrees are one stack.
    #[test]
    fn test_shared_label_combines_directories() {
        let temp = tempfile::tempdir().unwrap();
        let (api, api_wt) = git_project(&temp.path().join("a"), "billing-api", "fix-1");
        let (web, web_wt) = git_project(&temp.path().join("b"), "billing-web", "fix-1");
        for dir in [&api, &api_wt] {
            write_config(dir, &[("api", ""), ("db", "")]);
        }
        for dir in [&web, &web_wt] {
            write_config(dir, &[("web", ""), ("db", "")]);
        }

        let members = [
            unsplit(&canonical(&web), "billing"),
            unsplit(&canonical(&api), "billing"),
        ];
        let (project, errors) = build_shared_project("billing", &members, worktree_dirs);
        assert_eq!(project.primary.labels(), vec!["api", "web"]);
        assert_eq!(project.worktrees["fix-1"].labels(), vec!["api", "web"]);
        assert!(
            errors.iter().any(|e| e.contains("'db'")),
            "a label both claim routes to neither: {errors:?}"
        );
        assert_eq!(project.primary.sole_dir(), None);
        // Both copies lost to each other, in the worktree as in the primary,
        // and neither to a worktree label.
        for checkout in [&project.primary, &project.worktrees["fix-1"]] {
            assert_eq!(checkout.colliding.len(), 2);
            assert!(checkout.shadowed.is_empty());
        }

        let mut registry = HostRegistry::default();
        registry.insert("billing".to_string(), project);
        let routed = |host: &str| match registry.resolve(host, "/", false) {
            HostTarget::Daemon { dir, .. } => Some(dir),
            _ => None,
        };
        assert_eq!(routed("api.billing"), Some(canonical(&api)));
        assert_eq!(routed("web.billing"), Some(canonical(&web)));
        assert_eq!(routed("web.fix-1.billing"), Some(canonical(&web_wt)));
        assert_eq!(routed("db.billing"), None);
    }

    #[test]
    fn test_shared_label_keeps_a_rejected_worktree_label_unrouted() {
        let temp = tempfile::tempdir().unwrap();
        let (api, api_wt) = git_project(&temp.path().join("a"), "billing-api", "fix-1");
        let (web, web_wt) = git_project(&temp.path().join("b"), "billing-web", "fix-1");
        let api_wt2 = temp.path().join("a/again");
        let admin = api.join(".git/worktrees/again");
        std::fs::create_dir_all(&admin).unwrap();
        std::fs::create_dir_all(&api_wt2).unwrap();
        std::fs::write(
            api_wt2.join(".git"),
            format!("gitdir: {}\n", admin.display()),
        )
        .unwrap();
        std::fs::write(
            admin.join("gitdir"),
            format!("{}\n", api_wt2.join(".git").display()),
        )
        .unwrap();
        std::fs::write(admin.join("commondir"), "../..\n").unwrap();
        for dir in [&api, &web, &web_wt] {
            write_config(dir, &[("web", "")]);
        }
        for dir in [&api_wt, &api_wt2] {
            std::fs::write(
                dir.join("pitchfork.toml"),
                "worktree_label = \"fix-1\"\n[daemons.api]\nrun = \"server\"\nport = 3000\n",
            )
            .unwrap();
        }

        let members = [
            unsplit(&canonical(&api), "billing"),
            unsplit(&canonical(&web), "billing"),
        ];
        let (project, errors) = build_shared_project("billing", &members, worktree_dirs);
        assert!(project.worktrees.is_empty(), "{errors:?}");

        // Also where the two worktrees hold the directory's only daemons.
        write_config(&api, &[]);
        let (project, errors) = build_shared_project("billing", &members, worktree_dirs);
        assert_eq!(project.rejected_worktrees, ["fix-1"], "{errors:?}");
        assert!(project.worktrees.is_empty(), "{errors:?}");
        write_config(&api, &[("web", "")]);

        // Neither a daemon taking the label nor the apex daemon answers for it.
        write_config(&web, &[("web", "proxy = \"@\""), ("fix-1", "")]);
        let (project, _) = build_shared_project("billing", &members, worktree_dirs);
        assert_eq!(project.primary.labels(), vec!["@", "web"]);
        let mut registry = HostRegistry::default();
        registry.insert("billing".to_string(), project);
        for host in ["fix-1.billing", "api.fix-1.billing"] {
            assert_eq!(served(&registry, host, true), None, "{host}");
        }
        assert!(served(&registry, "other.billing", true).is_some());
    }

    #[test]
    fn test_shares_daemon_id_counts_rejected_worktrees() {
        let temp = tempfile::tempdir().unwrap();
        let (api, api_wt) = git_project(&temp.path().join("a"), "billing-api", "fix-1");
        let (web, web_wt) = git_project(&temp.path().join("b"), "billing-web", "fix-1");
        for dir in [&api, &web] {
            write_config(dir, &[("web", "")]);
        }
        write_config(&api_wt, &[("api", "")]);
        std::fs::write(
            web_wt.join("pitchfork.toml"),
            "worktree_label = \"release\"\n[daemons.api]\nrun = \"server\"\nport = 3000\n",
        )
        .unwrap();
        let web_wt2 = temp.path().join("b").join("fix-2");
        let admin = web.join(".git/worktrees/fix-2");
        std::fs::create_dir_all(&admin).unwrap();
        std::fs::create_dir_all(&web_wt2).unwrap();
        std::fs::write(
            web_wt2.join(".git"),
            format!("gitdir: {}\n", admin.display()),
        )
        .unwrap();
        std::fs::write(
            admin.join("gitdir"),
            format!("{}\n", web_wt2.join(".git").display()),
        )
        .unwrap();
        std::fs::write(admin.join("commondir"), "../..\n").unwrap();
        std::fs::copy(
            web_wt.join("pitchfork.toml"),
            web_wt2.join("pitchfork.toml"),
        )
        .unwrap();

        // `web`'s two worktrees both claim `release`, so neither is routed.
        let members = [unsplit(&canonical(&web), "billing")];
        let (project, errors) = build_shared_project("billing", &members, worktree_dirs);
        assert!(!project.worktrees.contains_key("release"), "{errors:?}");
        let members = [
            unsplit(&canonical(&api), "billing"),
            unsplit(&canonical(&web), "billing"),
        ];
        let (project, _) = build_shared_project("billing", &members, worktree_dirs);
        let mut registry = HostRegistry::default();
        registry.insert("billing".to_string(), project);
        assert!(registry.shares_daemon_id("fix-1", "api"));
    }

    #[test]
    fn test_shares_daemon_id_counts_projects_with_nothing_routed() {
        let mut registry = HostRegistry::default();
        for dir in ["/a/fix-1", "/b/fix-1"] {
            let mut primary = checkout(dir, "fix-1", &[]);
            primary.declared = vec![Declaration {
                namespace: "fix-1".into(),
                name: "api".into(),
                checkout: PathBuf::from(dir),
                dir: PathBuf::from(dir),
            }];
            let project = ProjectHosts {
                label: dir.to_string(),
                primary,
                primary_label: None,
                worktrees: HashMap::new(),
                rejected_worktrees: Vec::new(),
            };
            registry.insert(dir.to_string(), project);
        }
        assert!(registry.projects.is_empty());
        assert!(registry.shares_daemon_id("fix-1", "api"));
    }

    #[test]
    fn test_shares_daemon_id_counts_a_worktree_without_a_label() {
        let temp = tempfile::tempdir().unwrap();
        let (api, api_wt) = git_project(&temp.path().join("a"), "billing-api", "fix-1");
        let (web, web_wt) = git_project(&temp.path().join("b"), "billing-web", "fix-1");
        for dir in [&api, &web] {
            write_config(dir, &[("web", "")]);
        }
        write_config(&api_wt, &[("api", "")]);
        std::fs::write(
            web_wt.join("pitchfork.toml"),
            "worktree_label = \"{{ nope\"\n[daemons.api]\nrun = \"server\"\nport = 3000\n",
        )
        .unwrap();

        let members = [
            unsplit(&canonical(&api), "billing"),
            unsplit(&canonical(&web), "billing"),
        ];
        let (project, _) = build_shared_project("billing", &members, worktree_dirs);
        let mut registry = HostRegistry::default();
        registry.insert("billing".to_string(), project);
        assert!(registry.shares_daemon_id("fix-1", "api"));
    }

    #[test]
    fn test_definition_serves_dir() {
        let temp = tempfile::tempdir().unwrap();
        let (repo, wt) = git_project(temp.path(), "shop", "fix-1");
        let config = |dir: &Path| dir.join("pitchfork.toml");
        std::fs::create_dir_all(repo.join("app")).unwrap();
        assert!(definition_serves_dir(&config(&repo), &repo));
        assert!(definition_serves_dir(&config(&repo), &repo.join("app")));
        assert!(!definition_serves_dir(&config(&repo), &wt));
        assert!(!definition_serves_dir(&config(&wt), &repo));
        assert!(definition_serves_dir(&config(temp.path()), temp.path()));
    }

    #[test]
    fn test_shares_daemon_id_counts_declarations_without_a_hostname() {
        let temp = tempfile::tempdir().unwrap();
        let (api, api_wt) = git_project(&temp.path().join("a"), "billing-api", "fix-1");
        let (web, web_wt) = git_project(&temp.path().join("b"), "billing-web", "fix-1");
        for dir in [&api, &api_wt, &web] {
            write_config(dir, &[("api", "")]);
        }
        // `api` loses its hostname to a collision inside the worktree.
        write_config(
            &web_wt,
            &[("api", "proxy = \"x\""), ("db", "proxy = \"x\"")],
        );

        let members = [
            unsplit(&canonical(&api), "billing"),
            unsplit(&canonical(&web), "billing"),
        ];
        let (project, _) = build_shared_project("billing", &members, worktree_dirs);
        let mut registry = HostRegistry::default();
        registry.insert("billing".to_string(), project);
        assert!(registry.shares_daemon_id("fix-1", "api"));
    }

    #[test]
    fn test_auto_host_survives_a_deleted_project_directory() {
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("gone");
        std::fs::create_dir_all(&repo).unwrap();
        write_config(&repo, &[("web", "")]);
        let (id, config) = daemon_config(&repo, "web");
        std::fs::remove_dir_all(&repo).unwrap();
        let _ = auto_host_for_daemon(&id, &config);
    }

    #[test]
    fn test_shared_label_names_the_daemon_another_directory_contests() {
        let temp = tempfile::tempdir().unwrap();
        let (api, _) = git_project(&temp.path().join("a"), "billing-api", "fix-1");
        let (web, _) = git_project(&temp.path().join("b"), "billing-web", "fix-1");
        write_config(&api, &[("x", "")]);
        write_config(&web, &[("one", "proxy = \"x\""), ("two", "proxy = \"x\"")]);

        let members = [
            unsplit(&canonical(&api), "billing"),
            unsplit(&canonical(&web), "billing"),
        ];
        let (project, errors) = build_shared_project("billing", &members, |_| Vec::new());
        assert!(project.primary.labels().is_empty());
        assert!(
            errors.iter().any(|e| e.contains("'billing-api/x'")),
            "{errors:?}"
        );
    }

    /// `worktree_label` set in a subdirectory's config names the worktree,
    /// as it does at the worktree root.
    #[test]
    fn test_worktree_label_from_a_subdirectory_config() {
        let temp = tempfile::tempdir().unwrap();
        let (repo, wt) = git_project(temp.path(), "sub", "sleepy-kapitsa-9f02fc");
        for checkout in [&repo, &wt] {
            std::fs::create_dir_all(checkout.join("app")).unwrap();
        }
        write_config(&repo.join("app"), &[("web", "")]);
        std::fs::write(
            wt.join("app/pitchfork.toml"),
            "worktree_label = \"fix-1\"\n[daemons.web]\nrun = \"server\"\nport = 3000\n",
        )
        .unwrap();

        let nested = [PathBuf::from("app")];
        assert_eq!(worktree_label(&wt, &nested).as_deref(), Some("fix-1"));
        let (id, config) = daemon_config(&wt.join("app"), "web");
        assert_eq!(
            auto_host_for_daemon(&id, &config).as_deref(),
            Some("web.fix-1.sub")
        );
        let registry = HostRegistry::from_dirs(&[repo.join("app")]);
        assert_eq!(
            registry.projects["sub"].worktree_labels(),
            vec!["fix-1".to_string()]
        );
    }

    /// Two subdirectories that declare one daemon ID under different labels
    /// get neither hostname: the state file runs only one of them, and either
    /// hostname would reach whichever copy that is.
    #[test]
    fn test_daemon_id_declared_in_two_subdirectories_routes_neither() {
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("shop");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        for (sub, label) in [("a", "left"), ("b", "right")] {
            std::fs::create_dir_all(repo.join(sub)).unwrap();
            std::fs::write(
                repo.join(sub).join("pitchfork.toml"),
                format!(
                    "namespace = \"shared\"\n[daemons.web]\nrun = \"server\"\nport = 3000\n\
                     proxy = \"{label}\"\n[daemons.{sub}-only]\nrun = \"server\"\nport = 3001\n"
                ),
            )
            .unwrap();
        }

        let registry = HostRegistry::from_dirs(&[repo.join("a"), repo.join("b")]);
        assert_eq!(
            registry.projects["shop"].primary.labels(),
            vec!["a-only", "b-only"]
        );
        assert_eq!(registry.errors.len(), 1, "{:?}", registry.errors);
        assert!(
            registry.errors[0].contains("'shared/web'"),
            "{}",
            registry.errors[0]
        );
    }

    /// `worktree_label` in the worktree's own config replaces its directory name.
    #[test]
    fn test_worktree_label_override() {
        let temp = tempfile::tempdir().unwrap();
        let (_repo, wt) = git_project(temp.path(), "my-repo", "sleepy-kapitsa-9f02fc");
        assert_eq!(
            worktree_label(&wt, &[]).as_deref(),
            Some("sleepy-kapitsa-9f02fc")
        );

        std::fs::write(wt.join("pitchfork.toml"), "worktree_label = \"Fix 1\"\n").unwrap();
        assert_eq!(worktree_label(&wt, &[]).as_deref(), Some("fix-1"));
    }

    /// A committed template gives worktrees with the same directory name (the
    /// Codex layout `<id>/<repo>`) distinct labels.
    #[test]
    fn test_worktree_label_template() {
        let temp = tempfile::tempdir().unwrap();
        let config = "worktree_label = \"{{ worktree.parent }}\"\n";
        let mut labels = Vec::new();
        for id in ["abc1", "Def2"] {
            let wt = temp.path().join(id).join("my-app");
            std::fs::create_dir_all(&wt).unwrap();
            std::fs::write(wt.join("pitchfork.toml"), config).unwrap();
            labels.push(worktree_label(&wt, &[]));
        }
        assert_eq!(labels, [Some("abc1".into()), Some("def2".into())]);

        let wt = temp.path().join("abc1").join("my-app");
        std::fs::write(
            wt.join("pitchfork.local.toml"),
            "worktree_label = \"w-{{ worktree.name }}-{{ worktree.path | split(pat='/') | length }}\"\n",
        )
        .unwrap();
        let depth = wt.to_string_lossy().split('/').count();
        assert_eq!(worktree_label(&wt, &[]), Some(format!("w-my-app-{depth}")));

        // A template that does not render leaves the worktree unrouted.
        std::fs::write(
            wt.join("pitchfork.local.toml"),
            "worktree_label = \"{{ nope }}\"\n",
        )
        .unwrap();
        assert_eq!(worktree_label(&wt, &[]), None);
    }

    /// A daemon opts out with `proxy = false` and gets no hostname; one without
    /// a port never had one to begin with; a string renames its label.
    #[test]
    fn test_auto_host_requires_port_and_opt_in() {
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("opt-in-repo");
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::write(
            repo.join("pitchfork.toml"),
            "[daemons.api]\nrun = \"server\"\nport = 3000\n\n\
             [daemons.admin]\nrun = \"server\"\nport = 3001\nproxy = false\n\n\
             [daemons.web-frontend]\nrun = \"server\"\nport = 3002\nproxy = \"web\"\n\n\
             [daemons.worker]\nrun = \"server\"\n",
        )
        .unwrap();

        let host = |name: &str| {
            let (id, config) = daemon_config(&repo, name);
            auto_host_for_daemon(&id, &config)
        };
        assert_eq!(host("api").as_deref(), Some("api.opt-in-repo"));
        assert_eq!(host("admin"), None);
        assert_eq!(host("web-frontend").as_deref(), Some("web.opt-in-repo"));
        assert_eq!(host("worker"), None);
    }

    /// Two daemons whose labels reduce to the same string are both dropped,
    /// and neither is advertised as a URL.
    #[test]
    fn test_daemon_label_collision_drops_both() {
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("dupe-repo");
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::write(
            repo.join("pitchfork.toml"),
            "[daemons.foo_bar]\nrun = \"server\"\nport = 3000\n\n\
             [daemons.foo-bar]\nrun = \"server\"\nport = 3001\n\n\
             [daemons.other]\nrun = \"server\"\nport = 3002\n",
        )
        .unwrap();

        let (hosts, errors) = CheckoutHosts::load(&repo, Path::new(""), &[]).unwrap();
        assert_eq!(hosts.labels(), vec!["other".to_string()]);
        assert_eq!(errors.len(), 1);
        assert!(errors[0].contains("foo-bar"), "{}", errors[0]);

        for name in ["foo_bar", "foo-bar"] {
            let (id, config) = daemon_config(&repo, name);
            assert_eq!(auto_host_for_daemon(&id, &config), None, "{name}");
        }
        let (id, config) = daemon_config(&repo, "other");
        assert_eq!(
            auto_host_for_daemon(&id, &config).as_deref(),
            Some("other.dupe-repo")
        );
    }

    /// A name that cannot fit alongside the configured TLD is refused by every
    /// surface, so nothing advertises an address DNS would reject.
    #[test]
    fn test_hostname_fits() {
        // The default TLD leaves room for three maximum-length labels.
        assert!(hostname_fits(&format!(
            "{}.{}.{}",
            "a".repeat(63),
            "b".repeat(63),
            "c".repeat(63)
        )));
        assert!(!hostname_fits(&"a".repeat(MAX_HOSTNAME_LEN)));
    }

    /// Two worktrees whose labels collide are dropped from the project, and
    /// neither advertises a URL the proxy would refuse to route.
    #[test]
    fn test_auto_host_none_for_colliding_worktrees() {
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("wt-repo");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        write_config(&repo, &[("api", "")]);

        let mut worktrees = Vec::new();
        for dir_name in ["fix-1", "fix.1"] {
            let admin = repo.join(format!(".git/worktrees/{dir_name}"));
            std::fs::create_dir_all(&admin).unwrap();
            let wt = temp.path().join(dir_name);
            std::fs::create_dir_all(&wt).unwrap();
            std::fs::write(wt.join(".git"), format!("gitdir: {}\n", admin.display())).unwrap();
            std::fs::write(
                admin.join("gitdir"),
                format!("{}\n", wt.join(".git").display()),
            )
            .unwrap();
            write_config(&wt, &[("api", "")]);
            worktrees.push(wt);
        }

        for wt in &worktrees {
            let (id, config) = daemon_config(wt, "api");
            assert_eq!(
                auto_host_for_daemon(&id, &config),
                None,
                "{} must not advertise a hostname",
                wt.display()
            );
        }
        // The primary checkout is unaffected by its worktrees' collision.
        let (id, config) = daemon_config(&repo, "api");
        assert_eq!(
            auto_host_for_daemon(&id, &config).as_deref(),
            Some("api.wt-repo")
        );
    }

    /// A worktree whose label equals a primary-checkout daemon label takes
    /// `<label>.<project>`, so that daemon is no longer advertised or listed,
    /// and the clash is reported. Here the label is the worktree's directory
    /// name.
    #[test]
    fn test_worktree_directory_label_shadows_primary_daemon() {
        let temp = tempfile::tempdir().unwrap();
        let (repo, wt) = git_project(temp.path(), "shadow-repo", "api");
        write_config(&repo, &[("api", ""), ("web", "")]);
        write_config(&wt, &[("api", "")]);

        let host = |dir: &Path, name: &str| {
            let (id, config) = daemon_config(dir, name);
            auto_host_for_daemon(&id, &config)
        };
        assert_eq!(host(&repo, "api"), None);
        assert_eq!(host(&repo, "web").as_deref(), Some("web.shadow-repo"));
        assert_eq!(host(&wt, "api").as_deref(), Some("api.api.shadow-repo"));

        let registry = HostRegistry::from_dirs(std::slice::from_ref(&repo));
        let project = &registry.projects["shadow-repo"];
        assert_eq!(project.primary.labels(), vec!["web".to_string()]);
        let shadowed: Vec<_> = project.primary.shadowed.iter().map(|d| &d.name).collect();
        assert_eq!(shadowed, ["api"]);
        assert_eq!(registry.errors.len(), 1, "{:?}", registry.errors);
        let err = &registry.errors[0];
        assert!(err.contains("'api.shadow-repo'"), "{err}");
        assert!(err.contains(&canonical(&wt).display().to_string()), "{err}");
        assert!(err.contains("`worktree_label`"), "{err}");
        assert!(err.contains("`proxy = \"<label>\"`"), "{err}");

        // The documented precedence holds: the worktree page wins.
        assert_eq!(
            registry.resolve("api.shadow-repo", "/", true),
            HostTarget::WorktreePage {
                project: "shadow-repo".into(),
                worktree: "api".into(),
            }
        );
    }

    /// The same clash when the worktree takes the label from `worktree_label`.
    #[test]
    fn test_worktree_label_setting_shadows_primary_daemon() {
        let temp = tempfile::tempdir().unwrap();
        let (repo, wt) = git_project(temp.path(), "relabel-repo", "feature-x");
        write_config(&repo, &[("admin", "")]);
        std::fs::write(
            wt.join("pitchfork.toml"),
            "worktree_label = \"Admin\"\n\n[daemons.admin]\nrun = \"server\"\nport = 3000\n",
        )
        .unwrap();

        let (id, config) = daemon_config(&repo, "admin");
        assert_eq!(auto_host_for_daemon(&id, &config), None);
        let (wt_id, wt_config) = daemon_config(&wt, "admin");
        assert_eq!(
            auto_host_for_daemon(&wt_id, &wt_config).as_deref(),
            Some("admin.admin.relabel-repo")
        );

        let registry = HostRegistry::from_dirs(std::slice::from_ref(&repo));
        // The project stays routable even though its primary checkout has
        // nothing left to route.
        let project = &registry.projects["relabel-repo"];
        assert!(project.primary.labels().is_empty());
        assert_eq!(registry.errors.len(), 1, "{:?}", registry.errors);
        assert!(
            registry.errors[0].contains("'admin.relabel-repo'"),
            "{}",
            registry.errors[0]
        );
    }

    /// The same clash when `worktree_label` is set in a subdirectory config,
    /// and the shadowed daemon is one that subdirectory declares.
    #[test]
    fn test_subdirectory_worktree_label_shadows_primary_daemon() {
        let temp = tempfile::tempdir().unwrap();
        let (repo, wt) = git_project(temp.path(), "subclash", "sleepy-kapitsa-9f02fc");
        for checkout in [&repo, &wt] {
            std::fs::create_dir_all(checkout.join("app")).unwrap();
        }
        write_config(&repo.join("app"), &[("web", ""), ("api", "")]);
        std::fs::write(
            wt.join("app/pitchfork.toml"),
            "worktree_label = \"web\"\n[daemons.web]\nrun = \"server\"\nport = 3000\n",
        )
        .unwrap();

        let (id, config) = daemon_config(&repo.join("app"), "web");
        assert_eq!(auto_host_for_daemon(&id, &config), None);
        let (id, config) = daemon_config(&repo.join("app"), "api");
        assert_eq!(
            auto_host_for_daemon(&id, &config).as_deref(),
            Some("api.subclash")
        );

        let registry = HostRegistry::from_dirs(&[repo.join("app")]);
        let primary = &registry.projects["subclash"].primary;
        assert_eq!(primary.labels(), vec!["api".to_string()]);
        assert_eq!(primary.shadowed.len(), 1);
        assert_eq!(primary.shadowed[0].namespace, id.namespace());
        assert!(
            registry.errors.iter().any(|e| e.contains("'web.subclash'")
                && e.contains(&format!("'{}/web'", id.namespace()))),
            "{:?}",
            registry.errors
        );
    }

    /// A worktree label that is itself dropped for colliding routes nothing,
    /// so it takes nothing away from the primary checkout's daemon.
    #[test]
    fn test_colliding_worktree_labels_shadow_nothing() {
        let found = vec![
            ("api".to_string(), checkout("/repos/a", "a", &[])),
            ("api".to_string(), checkout("/repos/b", "b", &[])),
        ];
        let (worktrees, _) = group_worktrees("myproj", found);
        let mut project = ProjectHosts {
            primary_label: None,
            label: "myproj".into(),
            primary: checkout("/repos/myproj", "myproj", &[("api", "api")]),
            worktrees,
            rejected_worktrees: Vec::new(),
        };
        assert!(shadow_primary_daemons(&mut project).is_empty());
        assert_eq!(project.primary.labels(), vec!["api".to_string()]);
    }

    /// A shadowed daemon is still one of its checkout's daemons when deciding
    /// whether checkouts that share a namespace can be told apart by ID.
    #[test]
    fn test_shares_daemon_id_counts_shadowed_daemons() {
        let mut primary = checkout("/repos/myproj", "myproj", &[("api", "api")]);
        let api = primary.daemons.remove("api").unwrap();
        primary.shadowed.push(api);
        let registry = HostRegistry {
            projects: HashMap::from([(
                "myproj".to_string(),
                ProjectHosts {
                    primary_label: None,
                    label: "myproj".into(),
                    primary,
                    worktrees: HashMap::from([(
                        "api".to_string(),
                        checkout("/repos/api", "myproj", &[("api", "api")]),
                    )]),
                    rejected_worktrees: Vec::new(),
                },
            )]),
            errors: vec![],
            unrouted_declared: Vec::new(),
        };
        assert!(registry.shares_daemon_id("myproj", "api"));
    }

    /// Checkouts that share a namespace cannot be told apart by daemon ID,
    /// which the proxy has to know before trusting a state record. Namespaces
    /// come from directory names, so the clash can span unrelated projects.
    #[test]
    fn test_shares_daemon_id() {
        let project = |label: &str, primary: CheckoutHosts, wts: Vec<(&str, CheckoutHosts)>| {
            (
                label.to_string(),
                ProjectHosts {
                    primary_label: None,
                    label: label.to_string(),
                    primary,
                    worktrees: wts.into_iter().map(|(l, c)| (l.to_string(), c)).collect(),
                    rejected_worktrees: Vec::new(),
                },
            )
        };

        // One project, one worktree, each with its own namespace.
        let mut registry = HostRegistry {
            projects: HashMap::from([project(
                "myproj",
                checkout("/repos/myproj", "myproj", &[("api", "api")]),
                vec![(
                    "fix-1",
                    checkout("/repos/fix-1", "fix-1", &[("api", "api")]),
                )],
            )]),
            errors: vec![],
            unrouted_declared: Vec::new(),
        };
        assert!(!registry.shares_daemon_id("myproj", "api"));
        assert!(!registry.shares_daemon_id("fix-1", "api"));

        // A worktree inheriting the project's explicit namespace clashes with
        // the primary checkout.
        registry
            .projects
            .get_mut("myproj")
            .unwrap()
            .worktrees
            .insert(
                "fix-2".to_string(),
                checkout("/repos/fix-2", "myproj", &[("api", "api")]),
            );
        assert!(registry.shares_daemon_id("myproj", "api"));

        // So does an identically named worktree of an unrelated project, whose
        // namespace is its directory name.
        let (label, other) = project(
            "other",
            checkout("/repos/other", "other", &[("api", "api")]),
            vec![(
                "fix-1",
                checkout("/repos/other/fix-1", "fix-1", &[("api", "api")]),
            )],
        );
        registry.projects.insert(label, other);
        assert!(registry.shares_daemon_id("fix-1", "api"));

        // A daemon only one checkout defines stays unambiguous.
        assert!(!registry.shares_daemon_id("myproj", "worker"));
    }

    /// Two worktrees reducing to one label are both dropped, and the error
    /// names both directories.
    #[test]
    fn test_worktree_label_collision_drops_both() {
        let found = vec![
            (
                "fix-1".to_string(),
                checkout("/repos/fix-1", "fix-1", &[("api", "api")]),
            ),
            (
                "fix-1".to_string(),
                checkout("/repos/fix.1", "fix-1b", &[("api", "api")]),
            ),
            (
                "fix-2".to_string(),
                checkout("/repos/fix-2", "fix-2", &[("api", "api")]),
            ),
        ];
        let (kept, errors) = group_worktrees("myproj", found);
        assert_eq!(kept.keys().collect::<Vec<_>>(), vec!["fix-2"]);
        assert_eq!(errors.len(), 1);
        assert!(errors[0].contains("/repos/fix-1"), "{}", errors[0]);
        assert!(errors[0].contains("/repos/fix.1"), "{}", errors[0]);
    }

    /// A label clash between registered labels is fixed by registering another
    /// label, not by a namespace that the registered label outranks.
    #[test]
    fn test_project_label_collision_message_depends_on_source() {
        let a = Path::new("/repos/a");
        let b = Path::new("/repos/b");
        let plain = project_label_collision_message("shop", a, b, false);
        assert!(plain.contains("`namespace`"), "{plain}");
        assert!(!plain.contains("--label"), "{plain}");
        let registered = project_label_collision_message("shop", a, b, true);
        assert!(
            registered.contains("pitchfork config add <file> --label <other>"),
            "{registered}"
        );
        assert!(!registered.contains("`namespace`"), "{registered}");
        for msg in [&plain, &registered] {
            assert!(msg.contains("'shop'") && msg.contains("/repos/a") && msg.contains("/repos/b"));
        }
    }

    /// Two projects that reduce to one label are reported, and neither is
    /// routed: answering for one would serve the wrong project's daemons.
    #[test]
    fn test_project_label_collision_routes_neither() {
        let temp = tempfile::tempdir().unwrap();
        let a = temp.path().join("a/shop");
        let b = temp.path().join("b/shop");
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        write_config(&a, &[("api", "")]);
        write_config(&b, &[("api", "")]);

        let registry = HostRegistry::from_dirs(&[a.clone(), b.clone()]);
        assert!(registry.project_labels().is_empty());
        assert_eq!(registry.errors.len(), 1);
        assert!(
            registry.errors[0].contains("shop"),
            "{}",
            registry.errors[0]
        );
        // The error names the checkout as the registry resolved it, which is
        // not always how the test spelled the path.
        assert!(
            registry.errors[0].contains(&canonical(&b).display().to_string()),
            "{}",
            registry.errors[0]
        );
        assert_eq!(
            registry.resolve("api.shop", "/", true),
            HostTarget::UnknownProject { known: vec![] }
        );
    }
}
