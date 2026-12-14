//! High-level batch operations for daemon management.
//!
//! This module provides batch operations that can be used by CLI, TUI, and Web UI.

use crate::Result;
use crate::cli::logs::{ReadyCheckType, create_ready_check_job, stream_startup_logs};
use crate::daemon::RunOptions;
use crate::daemon_id::DaemonId;
use crate::deps::{compute_reverse_stop_order, resolve_dependencies};
use crate::ipc::client::IpcClient;
use crate::pitchfork_toml::{
    HealthCmd, HealthHttp, HealthPort, PitchforkToml, PitchforkTomlDaemon, ReadyCmd, ReadyHttp,
    ReadyOutput, ReadyPort, project_dir_for_config,
};
use chrono::{DateTime, Local};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Result of a daemon run operation
#[derive(Debug, Clone)]
pub struct RunResult {
    pub started: bool,
    /// The daemon ran to completion rather than starting a service.
    pub oneshot: bool,
    pub exit_code: Option<i32>,
    pub start_time: DateTime<Local>,
    pub resolved_ports: Vec<u16>,
    /// Error message if the daemon failed to start
    pub error_message: Option<String>,
}

/// Result of batch start operation
pub struct StartResult {
    /// Daemons that were successfully started (id, start_time, resolved_ports)
    pub started: Vec<(DaemonId, DateTime<Local>, Vec<u16>)>,
    /// Whether any daemon failed to start
    pub any_failed: bool,
    /// Daemons that failed to start, with the reason, in the order they failed.
    /// A dependency failure stops the run, so its dependents never appear here.
    pub failed: Vec<(DaemonId, String)>,
    /// Deferred job status updates — caller must apply these
    /// after all tasks complete, before calling progress::stop()
    pub pending_job_updates: Vec<PendingJobUpdate>,
}

/// Result of batch stop operation
#[derive(Debug)]
pub struct StopResult {
    /// Whether any daemon failed to stop
    pub any_failed: bool,
}

/// A deferred progress job status update.
///
/// Created by spawn tasks, applied by the caller after all log streaming has stopped
/// to prevent `println()` from resetting the progress frame tracker (LINES).
pub struct PendingJobUpdate {
    pub job: Option<Arc<clx::progress::ProgressJob>>,
    pub id: DaemonId,
    pub run_result: std::result::Result<RunResult, miette::Report>,
}

/// Result of spawning a start task
pub struct SpawnTaskResult {
    /// Daemon ID
    pub id: DaemonId,
    /// Progress job for this daemon (None if --quiet)
    pub job: Option<Arc<clx::progress::ProgressJob>>,
    /// Raw IPC run result (used by caller to update job status after all tasks complete)
    pub run_result: std::result::Result<RunResult, miette::Report>,
}

/// Options for starting daemons
#[derive(Debug, Clone, Default)]
pub struct StartOptions {
    /// Force restart if already running
    pub force: bool,
    /// Restart a running daemon whose config or watched files changed
    pub if_changed: bool,
    /// This start came from entering a directory rather than from a person
    /// asking for it, so a `oneshot` task that has already completed is left
    /// alone — including when it is reached as a dependency, which is how the
    /// migrate-then-api layout reaches it.
    pub on_directory_enter: bool,
    /// Shell PID for autostop tracking
    pub shell_pid: Option<u32>,
    /// Override ready delay
    pub delay: Option<u64>,
    /// Override ready output pattern
    pub output: Option<String>,
    /// Override ready HTTP endpoint
    pub http: Option<String>,
    /// Override ready port
    pub port: Option<u16>,
    /// Override ready command
    pub cmd: Option<String>,
    /// Override health check command
    pub health_cmd: Option<String>,
    /// Override health check HTTP endpoint
    pub health_http: Option<String>,
    /// Override health check TCP port
    pub health_port: Option<u16>,
    /// Ports the daemon is expected to bind to (None = not specified, use config)
    pub expected_port: Option<Vec<u16>>,
    /// Port auto-bump configuration (None = use config, Some = override)
    pub auto_bump_port: Option<crate::config_types::PortBump>,
    /// Number of times to retry on failure (for ad-hoc daemons)
    pub retry: Option<crate::config_types::Retry>,
    /// Suppress output (ready check hints, startup logs)
    pub quiet: bool,
    /// Set only by the proxy's auto-start: the daemons of this start that may
    /// be stopped for inactivity, each with its grace period in milliseconds.
    /// A daemon not in the map is started as explicit.
    ///
    /// Every other start leaves this `None`, which makes it explicit: it
    /// claims the daemons it names and their dependencies from idle shutdown
    /// before starting anything.
    pub proxy_idle: Option<HashMap<DaemonId, u64>>,
}

/// Whether a daemon started from config runs under mise, and the project's
/// `general.mise_bin` when it does, both from the daemon's project settings.
///
/// For the starts the supervisor makes from config by itself (scheduled runs
/// of a config-only cron daemon, `boot_start`), which do not go through
/// [`build_run_options`] and would otherwise use the supervisor's settings.
pub(crate) fn project_mise_options(config: &PitchforkTomlDaemon) -> (bool, Option<PathBuf>) {
    if !crate::template::mise_enabled(config) {
        return (false, None);
    }
    let project_dir = resolve_config_base_dir(config.path.as_deref());
    let (settings, resolved) = crate::settings::Settings::resolve_from_dir(&project_dir);
    (true, settings.project_mise_bin(&resolved, &project_dir))
}

/// Build RunOptions from a daemon configuration and start options.
///
/// This is a shared helper used by both IpcClient batch operations and Web UI.
/// It handles:
/// - Command parsing from the config's run string
/// - Extracting all config values (cron, retry, ready checks, depends, etc.)
/// - Merging CLI/API overrides with config defaults
pub async fn build_run_options(
    id: &DaemonId,
    daemon_config: &PitchforkTomlDaemon,
    overrides: Option<&StartOptions>,
) -> std::result::Result<RunOptions, String> {
    let cmd = daemon_config
        .run
        .argv()
        .map_err(|e| format!("Failed to parse command: {e}"))?;

    let mut run_opts = daemon_config.to_run_options(id, cmd);
    // Taken before any override or client state is applied, so it changes only
    // when the daemon's definition does.
    run_opts.config_hash = Some(config_hash(&run_opts)?);
    run_opts.wait_ready = true;
    run_opts.on_directory_enter = overrides.is_some_and(|o| o.on_directory_enter);
    run_opts.proxy_idle_timeout_ms = overrides
        .and_then(|o| o.proxy_idle.as_ref())
        .and_then(|idle| idle.get(id))
        .copied();

    if let Some(opts) = overrides {
        run_opts.shell_pid = opts.shell_pid;
        run_opts.force = opts.force;
        run_opts.if_changed = opts.if_changed;
        run_opts.ready_delay = opts.delay.or(run_opts.ready_delay);
        run_opts.ready_output =
            merge_ready_output_override(run_opts.ready_output, opts.output.clone());
        run_opts.ready_http = merge_ready_http_override(run_opts.ready_http, opts.http.clone());
        run_opts.ready_port = if let Some(port) = opts.port {
            Some(ReadyPort {
                port: Some(port),
                template: None,
                timeout: run_opts.ready_port.as_ref().and_then(|p| p.timeout),
            })
        } else {
            run_opts.ready_port.clone()
        };
        run_opts.ready_cmd = merge_ready_cmd_override(run_opts.ready_cmd, opts.cmd.clone());
        run_opts.health_cmd =
            merge_health_cmd_override(run_opts.health_cmd, opts.health_cmd.clone());
        run_opts.health_http =
            merge_health_http_override(run_opts.health_http, opts.health_http.clone());
        run_opts.health_port = merge_health_port_override(run_opts.health_port, opts.health_port);
        if let Some(ref expected) = opts.expected_port {
            run_opts.port.get_or_insert_with(Default::default).expect = expected.clone();
        }
        if let Some(bump) = opts.auto_bump_port {
            run_opts.port.get_or_insert_with(Default::default).bump = bump;
        }
    }

    // A oneshot is ready when its process exits 0. Config load rejects
    // `ready_*`/`health_*` on such a daemon, but the CLI's --delay/--port/etc.
    // overrides are applied above and would otherwise install a check that
    // races the process it is meant to describe.
    if run_opts.oneshot {
        run_opts.ready_delay = None;
        run_opts.ready_output = None;
        run_opts.ready_http = None;
        run_opts.ready_port = None;
        run_opts.ready_cmd = None;
        run_opts.health_cmd = None;
        run_opts.health_http = None;
        run_opts.health_port = None;
    }

    // Resolve project-scoped defaults in the client process after all readiness
    // overrides are merged. The supervisor is long-lived and may have been
    // started from a different directory.
    if run_opts.mise != Some(false)
        || run_opts.oneshot
        || should_inject_default_ready_delay(&run_opts)
    {
        let project_dir = resolve_config_base_dir(daemon_config.path.as_deref());
        let (project_settings, project_mise_bin) = tokio::task::spawn_blocking(move || {
            let (settings, resolved) = crate::settings::Settings::resolve_from_dir(&project_dir);
            let mise_bin = settings.project_mise_bin(&resolved, &project_dir);
            (settings, mise_bin)
        })
        .await
        .map_err(|e| format!("Failed to load project settings: {e}"))?;
        if run_opts.mise.is_none() {
            run_opts.mise = Some(project_settings.general.mise);
        }
        // Only an explicit setting: searching for mise when none is set stays
        // with the supervisor, which is where the command runs.
        if run_opts.mise == Some(true) {
            run_opts.mise_bin = project_mise_bin;
        }
        if should_inject_default_ready_delay(&run_opts) {
            run_opts.ready_delay = Some(project_settings.general_ready_delay_secs()?);
        }
        if run_opts.oneshot {
            // Carried on the request so the supervisor waits exactly as long
            // as the client does. Resolving it there instead would read the
            // supervisor's own directory, where the project's setting is not
            // visible, and the shorter of the two deadlines would win.
            run_opts.oneshot_wait = Some(project_settings.supervisor_oneshot_wait());
        }
    }

    Ok(run_opts)
}

/// Fingerprint of a daemon's definition, for `start --if-changed`.
pub(crate) fn config_hash(run_opts: &RunOptions) -> std::result::Result<String, String> {
    let mut run_opts = run_opts.clone();
    // Log retention reads this from config, so a change needs no restart.
    // `on_output_hook` is compared: a running daemon keeps the one it started with.
    run_opts.archive_hook = None;
    if let Some(context) = &run_opts.deferred_template_context {
        run_opts.deferred_template_context =
            Some(comparable_template_context(context, &run_opts.depends)?);
    }
    serde_json::to_vec(&run_opts)
        .map(|bytes| xx::hash::sha256(&bytes))
        .map_err(|e| format!("Failed to fingerprint daemon config: {e}"))
}

/// The template context of a `run` left for `mise x`, without what differs
/// between two starts of the same definition. Its `daemons` map lists whichever
/// daemons had known ports at the time, including this one once it has run, so
/// only the dependencies are kept, in a fixed order.
fn comparable_template_context(
    context: &str,
    depends: &[DaemonId],
) -> std::result::Result<String, String> {
    let mut context: serde_json::Value = serde_json::from_str(context)
        .map_err(|e| format!("Failed to read template context: {e}"))?;
    if let Some(daemons) = context.get_mut("daemons").and_then(|d| d.as_object_mut()) {
        let depends: HashSet<String> = depends.iter().map(|id| id.qualified()).collect();
        let kept: BTreeMap<String, serde_json::Value> = std::mem::take(daemons)
            .into_iter()
            .filter(|(_, state)| {
                state
                    .get("id")
                    .and_then(|id| id.as_str())
                    .is_some_and(|id| depends.contains(id))
            })
            .collect();
        daemons.extend(kept);
    }
    Ok(context.to_string())
}

/// The requested ids a start has nothing to run from yet: neither in config
/// nor among the running daemons. Only these need the supervisor's records of
/// stopped daemons, so a start that names nothing else never asks for them.
fn ids_without_a_source(
    ids: &[DaemonId],
    pt: &PitchforkToml,
    adhoc_daemons: &HashMap<DaemonId, crate::daemon::Daemon>,
) -> Vec<DaemonId> {
    ids.iter()
        .filter(|id| !pt.daemons.contains_key(*id) && !adhoc_daemons.contains_key(*id))
        .cloned()
        .collect()
}

/// Whether a start can run this record again from its saved command: a
/// stopped daemon that `pitchfork run` made and config does not define.
fn restartable_adhoc(daemon: &crate::daemon::Daemon, pt: &PitchforkToml) -> bool {
    daemon.id != DaemonId::pitchfork()
        && daemon.pid.is_none()
        && daemon.cmd.is_some()
        && daemon.is_adhoc()
        && !pt.daemons.contains_key(&daemon.id)
}

/// Add the stopped `pitchfork run` daemons among `records` to the ad-hoc
/// daemons a start can run, without replacing a running one. Returns the ids
/// of the records that cannot be started this way.
fn add_stopped_adhoc_daemons(
    adhoc_daemons: &mut HashMap<DaemonId, crate::daemon::Daemon>,
    records: Vec<crate::daemon::Daemon>,
    pt: &PitchforkToml,
) -> HashSet<DaemonId> {
    let mut unstartable = HashSet::new();
    for daemon in records {
        if restartable_adhoc(&daemon, pt) {
            adhoc_daemons.entry(daemon.id.clone()).or_insert(daemon);
        } else {
            unstartable.insert(daemon.id);
        }
    }
    unstartable
}

/// Why a requested daemon cannot be started.
fn not_startable_reason(id: &DaemonId, in_state: bool) -> String {
    if in_state {
        format!(
            "Daemon {id} is in state but has no config entry and no `pitchfork run` command to start it from; run it with `pitchfork run {id} -- <command>` or add it back to config"
        )
    } else {
        format!("Daemon {id} not found in config or state")
    }
}

pub(crate) fn should_inject_default_ready_delay(opts: &RunOptions) -> bool {
    // A oneshot's readiness is its exit, so a delay would only be a second,
    // conflicting answer to the same question.
    !opts.oneshot
        && opts.ready_delay.is_none()
        && opts.ready_output.is_none()
        && opts.ready_http.is_none()
        && opts.ready_port.is_none()
        && opts.ready_cmd.is_none()
}

/// The ready port an ad-hoc daemon was run with, for a restart that keeps it.
///
/// A record saved before `configured_ready_port` existed has only
/// `ready_port`, the port the last run checked. When that run's ports were
/// bumped and it checked one of them, the record cannot tell a ready port
/// bumped along with the expected ports from one given as the bumped number,
/// so no port is kept rather than possibly the wrong one.
fn saved_ready_port(saved: &crate::daemon::Daemon) -> Option<ReadyPort> {
    if saved.configured_ready_port.is_some() {
        return saved.configured_ready_port.clone();
    }
    let ready_port = saved.ready_port.clone()?;
    let expected = saved
        .port
        .as_ref()
        .map(|p| p.expect.as_slice())
        .unwrap_or_default();
    let bumped = !expected.is_empty() && saved.resolved_port.as_slice() != expected;
    let checked_a_resolved_port = ready_port
        .port
        .is_some_and(|port| saved.resolved_port.contains(&port));
    (!(bumped && checked_a_resolved_port)).then_some(ready_port)
}

/// Render Tera templates for a single daemon config before starting it.
///
/// Merges top-level `[env]` defaults into the daemon's env (per-daemon wins),
/// renders all template-enabled fields, and uses the currently-running daemons'
/// resolved ports (read from the state file) as template context.
///
/// Used by the single-daemon start path (`start_daemon`), which doesn't go
/// through the batch dependency-resolution path.
pub(crate) fn render_daemon_config(
    id: &DaemonId,
    daemon_config: &mut PitchforkTomlDaemon,
    pt: &PitchforkToml,
) -> Result<()> {
    let resolved_daemons = crate::state_file::StateFile::read(&*crate::env::PITCHFORK_STATE_FILE)
        .map(|sf| {
            sf.daemons
                .iter()
                .filter_map(|(id, d)| {
                    if d.resolved_port.is_empty() {
                        None
                    } else {
                        Some((id.clone(), d.resolved_port.clone()))
                    }
                })
                .collect::<HashMap<DaemonId, Vec<u16>>>()
        })
        .unwrap_or_default();

    render_daemon_config_with(id, daemon_config, pt, &resolved_daemons)
}

/// [`render_daemon_config`] with the running daemons' resolved ports given
/// rather than read from the state file.
///
/// The supervisor holds the current state in memory, and the copy on disk can
/// trail it: a daemon it has just started may not be written out yet.
pub(crate) fn render_daemon_config_with(
    id: &DaemonId,
    daemon_config: &mut PitchforkTomlDaemon,
    pt: &PitchforkToml,
    resolved_daemons: &HashMap<DaemonId, Vec<u16>>,
) -> Result<()> {
    let mut ctx =
        crate::template::TemplateContext::new(id, daemon_config, resolved_daemons, &pt.daemons);
    crate::template::render_daemon_templates(daemon_config, &mut ctx, pt.env_for(id))
        .map_err(|e| miette::miette!("Template render error for daemon {id}: {e}"))
}

fn merge_ready_http_override(
    configured: Option<ReadyHttp>,
    override_url: Option<String>,
) -> Option<ReadyHttp> {
    match (configured, override_url) {
        (Some(mut ready_http), Some(url)) => {
            ready_http.url = url;
            Some(ready_http)
        }
        (None, Some(url)) => Some(ReadyHttp::new(url)),
        (ready_http, None) => ready_http,
    }
}

fn merge_ready_cmd_override(
    configured: Option<ReadyCmd>,
    override_cmd: Option<String>,
) -> Option<ReadyCmd> {
    match (configured, override_cmd) {
        (Some(mut ready_cmd), Some(cmd)) => {
            ready_cmd.run = cmd.into();
            Some(ready_cmd)
        }
        (None, Some(cmd)) => Some(ReadyCmd::new(cmd)),
        (ready_cmd, None) => ready_cmd,
    }
}

fn merge_health_cmd_override(
    configured: Option<HealthCmd>,
    override_cmd: Option<String>,
) -> Option<HealthCmd> {
    match (configured, override_cmd) {
        (Some(mut health_cmd), Some(cmd)) => {
            health_cmd.run = cmd.into();
            Some(health_cmd)
        }
        (None, Some(cmd)) => Some(HealthCmd::new(cmd)),
        (health_cmd, None) => health_cmd,
    }
}

fn merge_health_http_override(
    configured: Option<HealthHttp>,
    override_url: Option<String>,
) -> Option<HealthHttp> {
    match (configured, override_url) {
        (Some(mut health_http), Some(url)) => {
            health_http.url = url;
            Some(health_http)
        }
        (None, Some(url)) => Some(HealthHttp::new(url)),
        (health_http, None) => health_http,
    }
}

fn merge_health_port_override(
    configured: Option<HealthPort>,
    override_port: Option<u16>,
) -> Option<HealthPort> {
    match (configured, override_port) {
        (Some(mut health_port), Some(port)) => {
            health_port.port = Some(port);
            health_port.template = None;
            Some(health_port)
        }
        (None, Some(port)) => Some(HealthPort::new(port)),
        (health_port, None) => health_port,
    }
}

fn merge_ready_output_override(
    configured: Option<ReadyOutput>,
    override_pattern: Option<String>,
) -> Option<ReadyOutput> {
    match (configured, override_pattern) {
        (Some(mut ready_output), Some(pattern)) => {
            ready_output.pattern = pattern;
            Some(ready_output)
        }
        (None, Some(pattern)) => Some(ReadyOutput::new(pattern)),
        (ready_output, None) => ready_output,
    }
}

/// Determine the effective ready check type from merged RunOptions.
/// Why a run that returned an exit code did not start.
fn failure_reason(rr: &RunResult, code: i32) -> String {
    rr.error_message
        .clone()
        .unwrap_or_else(|| format!("exited with code {code}"))
}

fn ready_check_type(opts: &RunOptions) -> ReadyCheckType {
    if opts.oneshot {
        ReadyCheckType::Completion
    } else if let Some(ref output) = opts.ready_output {
        ReadyCheckType::Output(output.pattern.clone())
    } else if let Some(ref http) = opts.ready_http {
        ReadyCheckType::Http(http.url.clone())
    } else if let Some(port) = opts.ready_port.as_ref().and_then(|p| p.as_port()) {
        ReadyCheckType::Port(port)
    } else if let Some(ref cmd) = opts.ready_cmd {
        ReadyCheckType::Cmd(cmd.run.to_string())
    } else if let Some(secs) = opts.ready_delay {
        ReadyCheckType::Delay(secs)
    } else {
        ReadyCheckType::Default
    }
}

/// Update a progress job's body and status based on the IPC run result.
///
/// Sets the body to a styled success or failure message and transitions
/// the job status to Done/Failed. For quiet mode (job = None), logs errors
/// to stderr instead.
///
/// Must be called after all log streaming has stopped to avoid `println()`
/// resetting the progress frame tracker (LINES), which causes duplicate output.
pub fn update_job_with_result(
    job: Option<&clx::progress::ProgressJob>,
    id: &DaemonId,
    result: &std::result::Result<RunResult, miette::Report>,
) {
    use clx::progress::ProgressStatus;

    let id_label = {
        let is_tty = std::io::stderr().is_terminal();
        let colors_enabled = is_tty && console::colors_enabled_stderr();
        crate::cli::logs::colored_id_label(&id.qualified(), colors_enabled)
    };

    let show_ts = crate::settings::settings().general.startup_log_timestamps;
    // When timestamps are off, the body uses {{spinner()}} which renders
    // as ✔/✗/spinner -- naturally 1 char wide, matching the "•" prefix
    // used by println.  When timestamps are on, we replace {{spinner()}}
    // with a dim timestamp string.
    let prefix = if show_ts {
        let now = chrono::Local::now();
        format!("{}", crate::ui::style::edim(now.format("%H:%M:%S")))
    } else {
        "{{spinner()}}".to_string()
    };

    if let Some(job) = job {
        match result {
            Ok(run_result) if run_result.started => {
                let body = if run_result.oneshot {
                    format!("{prefix} pitchfork: {id_label} completed")
                } else if run_result.resolved_ports.is_empty() {
                    format!("{prefix} pitchfork: {id_label} started")
                } else {
                    let port_str = run_result
                        .resolved_ports
                        .iter()
                        .map(ToString::to_string)
                        .collect::<Vec<_>>()
                        .join(", ");
                    let port_label = if run_result.resolved_ports.len() == 1 {
                        "port"
                    } else {
                        "ports"
                    };
                    format!(
                        "{prefix} pitchfork: {id_label} started on {port_label} {}",
                        crate::ui::style::ncyan(&port_str)
                    )
                };
                job.set_body(body);
                job.set_status(ProgressStatus::Done);
            }
            Ok(run_result) => {
                if run_result.exit_code.is_none() && !run_result.started {
                    job.remove();
                    return;
                }
                let exit_info = run_result
                    .exit_code
                    .map(|c| format!(" (exit code {c})"))
                    .unwrap_or_default();
                let error_detail = run_result
                    .error_message
                    .as_ref()
                    .map(|msg| format!(": {msg}"))
                    .unwrap_or_default();
                job.set_body(format!(
                    "{prefix} pitchfork: {id_label} failed{exit_info}{error_detail}"
                ));
                job.set_status(ProgressStatus::Failed);
            }
            Err(e) => {
                job.set_body(format!("{prefix} pitchfork: {id_label} failed: {e}"));
                job.set_status(ProgressStatus::Failed);
            }
        }
    } else if let Ok(run_result) = result {
        if !run_result.started && run_result.exit_code.is_some() {
            if let Some(ref msg) = run_result.error_message {
                error!("{msg}");
            }
            if let Ok(lines) = crate::cli::logs::collect_startup_logs(id, run_result.start_time) {
                crate::cli::logs::print_error_logs_block(&lines);
            }
        }
    } else if let Err(e) = result {
        error!("Failed to start daemon {id}: {e}");
    }
}

impl IpcClient {
    // =========================================================================
    // Helper functions for resolving daemon IDs
    // =========================================================================

    /// Get all configured daemon IDs from pitchfork.toml files (both local and global)
    pub fn get_all_configured_daemons() -> Result<Vec<DaemonId>> {
        Ok(PitchforkToml::all_merged()?
            .daemons
            .keys()
            .cloned()
            .collect())
    }

    /// Get local configured daemon IDs (from pitchfork.toml files in current directory hierarchy)
    ///
    /// This excludes daemons from global config files (~/.config/pitchfork/config.toml
    /// and /etc/pitchfork/config.toml), returning only daemons defined in project-level
    /// pitchfork.toml files.
    pub fn get_local_configured_daemons() -> Result<Vec<DaemonId>> {
        Self::get_configured_daemons_filtered(|id| id.namespace() != "global")
    }

    /// Get global configured daemon IDs (from ~/.config/pitchfork/config.toml and /etc/pitchfork/config.toml)
    ///
    /// This returns only daemons defined in global config files, excluding project-level
    /// pitchfork.toml files.
    pub fn get_global_configured_daemons() -> Result<Vec<DaemonId>> {
        Self::get_configured_daemons_filtered(|id| id.namespace() == "global")
    }

    /// Get configured daemon IDs filtered by a predicate
    fn get_configured_daemons_filtered<F>(predicate: F) -> Result<Vec<DaemonId>>
    where
        F: Fn(&DaemonId) -> bool,
    {
        Ok(PitchforkToml::all_merged()?
            .daemons
            .into_keys()
            .filter(predicate)
            .collect())
    }

    /// Get IDs of currently running daemons
    pub async fn get_running_daemons(&self) -> Result<Vec<DaemonId>> {
        Ok(self
            .active_daemons()
            .await?
            .iter()
            .filter(|d| d.status.is_running() || d.status.is_waiting())
            .map(|d| d.id.clone())
            .collect())
    }

    /// Get IDs of the daemons `stop --all` acts on: the running ones, plus
    /// any being restarted, which has no process between the restart's stop
    /// and its start but would come back if left out.
    pub async fn get_stoppable_daemons(&self) -> Result<Vec<DaemonId>> {
        // Every daemon the supervisor knows of: those with a process, and
        // those the state file records (a restarting one may have none).
        let mut known: Vec<DaemonId> = self
            .active_daemons()
            .await?
            .into_iter()
            .map(|d| d.id)
            .collect();
        for id in crate::state_file::StateFile::get().daemons.keys() {
            if *id != DaemonId::pitchfork() && !known.contains(id) {
                known.push(id.clone());
            }
        }
        self.stoppable_among(&known).await
    }

    /// The daemons among `ids` a stop has something to do for: running,
    /// waiting or being restarted, all judged from one read of the
    /// supervisor's records so that a restart finishing in between cannot
    /// slip past both checks. The state file would lag a restart that has
    /// just begun.
    async fn stoppable_among(&self, ids: &[DaemonId]) -> Result<Vec<DaemonId>> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        Ok(self
            .daemons(ids)
            .await?
            .into_iter()
            .filter(|d| {
                (d.pid.is_some() && (d.status.is_running() || d.status.is_waiting()))
                    || d.status.is_restarting()
            })
            .map(|d| d.id)
            .collect())
    }

    /// Get IDs of currently running daemons that are configured
    /// for stop / restart with --local or --global
    pub async fn get_running_configured_daemons(&self, global: bool) -> Result<Vec<DaemonId>> {
        Self::only_configured(self.get_running_daemons().await?, global)
    }

    /// Like [`Self::get_stoppable_daemons`], limited to the daemons
    /// configured for `stop --local` / `--global`.
    pub async fn get_stoppable_configured_daemons(&self, global: bool) -> Result<Vec<DaemonId>> {
        Self::only_configured(self.get_stoppable_daemons().await?, global)
    }

    fn only_configured(ids: Vec<DaemonId>, global: bool) -> Result<Vec<DaemonId>> {
        let configured: HashSet<DaemonId> = if global {
            Self::get_global_configured_daemons()?
        } else {
            Self::get_local_configured_daemons()?
        }
        .into_iter()
        .collect();

        Ok(ids
            .into_iter()
            .filter(|id| configured.contains(id))
            .collect())
    }

    // =========================================================================
    // High-level batch operations (for CLI, TUI, Web UI)
    // =========================================================================

    /// Start daemons by ID with dependency resolution
    ///
    /// Handles:
    /// - ID resolution (short ID to qualified ID based on current directory)
    /// - Dependency resolution (starts dependencies first)
    /// - Disabled daemon filtering
    /// - Already running daemon detection
    /// - Parallel execution within dependency levels
    /// - Ad-hoc daemon restart using saved commands
    pub async fn start_daemons(
        self: &Arc<Self>,
        ids: &[DaemonId],
        opts: StartOptions,
    ) -> Result<StartResult> {
        let pt = PitchforkToml::all_merged_all_namespaces().await?;
        self.start_daemons_with_config(ids, opts, pt).await
    }

    /// [`Self::start_daemons`] against a configuration the caller loaded.
    ///
    /// The proxy runs inside the supervisor, whose working directory is not the
    /// project a request names, so it loads the configuration from that
    /// project's directory instead. `pt` must hold every daemon in the
    /// requested daemons' dependency graph.
    pub async fn start_daemons_with_config(
        self: &Arc<Self>,
        ids: &[DaemonId],
        opts: StartOptions,
        pt: PitchforkToml,
    ) -> Result<StartResult> {
        let disabled_daemons = self.get_disabled_daemons().await?;

        // Get all active daemons for ad-hoc restart support
        let all_daemons = self.active_daemons().await?;
        let mut adhoc_daemons: HashMap<DaemonId, crate::daemon::Daemon> = all_daemons
            .into_iter()
            .filter(|d| !pt.daemons.contains_key(&d.id))
            .map(|d| (d.id.clone(), d))
            .collect();
        // A stopped `pitchfork run` daemon starts again from its saved command,
        // as a stopped config daemon does from its config. Its record comes
        // from the supervisor, which owns the state; it is asked only for the
        // requested daemons that are neither in config nor running.
        let without_source = ids_without_a_source(ids, &pt, &adhoc_daemons);
        let unstartable = if without_source.is_empty() {
            HashSet::new()
        } else {
            let records = self.daemons(&without_source).await?;
            add_stopped_adhoc_daemons(&mut adhoc_daemons, records, &pt)
        };

        // Filter out disabled daemons from the requested list
        let requested_ids: Vec<DaemonId> = ids
            .iter()
            .filter(|id| {
                if disabled_daemons.contains(id) {
                    warn!("Daemon {id} is disabled");
                    false
                } else {
                    true
                }
            })
            .cloned()
            .collect();

        if requested_ids.is_empty() {
            return Ok(StartResult {
                started: vec![],
                any_failed: false,
                failed: vec![],
                pending_job_updates: vec![],
            });
        }

        // Separate config-based daemons from ad-hoc daemons
        let (config_ids, adhoc_ids): (Vec<DaemonId>, Vec<DaemonId>) = requested_ids
            .into_iter()
            .partition(|id| pt.daemons.contains_key(id));

        // An explicit start takes these daemons, and what they depend on, away
        // from idle shutdown — the same outcome as if it had started them
        // before the proxy did. Done before the running snapshot below, since
        // the supervisor answers only once an idle stop already under way has
        // finished, and the daemon must then be seen as stopped and started.
        if opts.proxy_idle.is_none() {
            let mut claimed = adhoc_ids.clone();
            match resolve_dependencies(&config_ids, &pt.daemons) {
                Ok(order) => claimed.extend(order.levels.into_iter().flatten()),
                // Reported by the start below; claim what was named.
                Err(_) => claimed.extend(config_ids.iter().cloned()),
            }
            self.claim_daemons(&claimed).await?;
        }

        // The ports of running daemons, for the templates of what depends on
        // them. A running daemon is still started like the rest rather than
        // skipped on this snapshot, which records it running from the moment
        // its process spawns and so cannot tell one that is ready from one
        // still waiting on its ready check. The supervisor can: it waits for
        // the run under way when there is one (an in-flight oneshot too), so
        // dependents start only once it is ready, and otherwise says the
        // daemon is already running.
        let active_daemons = self.active_daemons().await?;
        let running_ports_map: HashMap<DaemonId, Vec<u16>> = active_daemons
            .into_iter()
            .filter(|d| {
                (d.status.is_running() || d.status.is_waiting()) && !d.resolved_port.is_empty()
            })
            .map(|d| (d.id, d.resolved_port))
            .collect();

        // Collect set of explicitly requested IDs for force restart check
        let explicitly_requested: HashSet<DaemonId> = ids.iter().cloned().collect();

        // Start daemons level by level
        let mut any_failed = false;
        let mut failed: Vec<(DaemonId, String)> = Vec::new();
        let mut successful_daemons: Vec<(DaemonId, DateTime<Local>, Vec<u16>)> = Vec::new();
        // Accumulated resolved ports from completed levels, available for template rendering
        let mut resolved_ports_map: std::collections::HashMap<DaemonId, Vec<u16>> =
            std::collections::HashMap::new();
        // Collect all task results for deferred job status updates
        let mut pending_job_updates: Vec<PendingJobUpdate> = Vec::new();

        // First, handle config-based daemons with dependency resolution
        if !config_ids.is_empty() {
            // Resolve dependencies to get start order (levels)
            let dep_order = resolve_dependencies(&config_ids, &pt.daemons)?;

            // A copy of a daemon template can use the other running daemons of
            // its instance, not only those it depends on, as when the
            // supervisor renders it. What this start runs is added level by
            // level below instead, so a restarted daemon's new port wins.
            let in_order: HashSet<&DaemonId> = dep_order.levels.iter().flatten().collect();
            let instances: HashSet<(&str, &str, &str)> = in_order
                .iter()
                .filter_map(|id| {
                    let instance = pt.daemons.get(*id)?.instance.as_ref()?;
                    Some((
                        id.namespace(),
                        instance.template.as_str(),
                        instance.name.as_str(),
                    ))
                })
                .collect();
            for (id, ports) in &running_ports_map {
                let same_instance = pt
                    .daemons
                    .get(id)
                    .and_then(|d| d.instance.as_ref())
                    .is_some_and(|i| {
                        instances.contains(&(id.namespace(), i.template.as_str(), i.name.as_str()))
                    });
                if same_instance && !in_order.contains(id) {
                    resolved_ports_map.insert(id.clone(), ports.clone());
                }
            }

            for (level_idx, level) in dep_order.levels.iter().enumerate() {
                let is_last_level = level_idx == dep_order.levels.len() - 1;
                let mut successful_this_level: Vec<(DaemonId, Vec<u16>)> = Vec::new();

                // Filter daemons to start in this level
                let to_start: Vec<DaemonId> = level
                    .iter()
                    .filter(|&id| {
                        // Skip disabled daemons (dependencies might be disabled)
                        if disabled_daemons.contains(id) {
                            warn!("Skipping disabled daemon {id} (dependency)");
                            return false;
                        }
                        true
                    })
                    .cloned()
                    .collect();

                for id in level {
                    if let Some(ports) = running_ports_map.get(id) {
                        resolved_ports_map.insert(id.clone(), ports.clone());
                    }
                }

                if to_start.is_empty() {
                    continue;
                }

                // Render this level's templates on a blocking worker: building a
                // context reads configuration and derives hostnames, which walks
                // each project's checkouts.
                let rendered = {
                    let ids: Vec<DaemonId> = to_start.clone();
                    let pt = pt.clone();
                    let ports = resolved_ports_map.clone();
                    tokio::task::spawn_blocking(move || {
                        ids.into_iter()
                            .filter_map(|id| {
                                let daemon_config = pt.daemons.get(&id)?;
                                let mut rendered_config = daemon_config.clone();
                                let mut template_ctx = crate::template::TemplateContext::new(
                                    &id,
                                    daemon_config,
                                    &ports,
                                    &pt.daemons,
                                );
                                // A dependency from another registered project
                                // keeps that project's `[env]` defaults; the
                                // requesting checkout's must not leak into it.
                                let result = crate::template::render_daemon_templates(
                                    &mut rendered_config,
                                    &mut template_ctx,
                                    pt.env_for(&id),
                                )
                                .map(|()| rendered_config);
                                Some((id, result))
                            })
                            .collect::<Vec<_>>()
                    })
                    .await
                };
                let rendered = match rendered {
                    Ok(rendered) => rendered,
                    Err(e) => {
                        // Nothing in this level was rendered, so nothing in it
                        // starts. Later levels depend on this one, so the run
                        // stops here rather than starting dependents whose
                        // prerequisites never ran.
                        error!("Template rendering task failed: {e}");
                        error!("Dependency failed, aborting remaining starts");
                        any_failed = true;
                        break;
                    }
                };

                // Start all daemons in this level concurrently
                let mut tasks = Vec::new();
                for (id, result) in rendered {
                    let rendered_config = match result {
                        Ok(config) => config,
                        Err(e) => {
                            error!("Template render error for daemon {id}: {e}");
                            any_failed = true;
                            failed.push((id, format!("template render error: {e}")));
                            continue;
                        }
                    };
                    let is_explicit = explicitly_requested.contains(&id);
                    let task = Self::spawn_start_task(id, &rendered_config, is_explicit, &opts);
                    tasks.push(task);
                }

                // Wait for all daemons in this level to complete before moving to next level
                for task in tasks {
                    match task.await {
                        Ok(result) => {
                            let SpawnTaskResult {
                                id,
                                job,
                                run_result,
                                ..
                            } = result;
                            match &run_result {
                                Ok(rr) if rr.started => {
                                    successful_this_level
                                        .push((id.clone(), rr.resolved_ports.clone()));
                                    successful_daemons.push((
                                        id.clone(),
                                        rr.start_time,
                                        rr.resolved_ports.clone(),
                                    ));
                                }
                                Ok(rr) => {
                                    if let Some(code) = rr.exit_code {
                                        any_failed = true;
                                        error!("Daemon {} failed to start", id);
                                        failed.push((id.clone(), failure_reason(rr, code)));
                                    } else {
                                        successful_this_level
                                            .push((id.clone(), rr.resolved_ports.clone()));
                                        if explicitly_requested.contains(&id) {
                                            if opts.if_changed {
                                                info!(
                                                    "Daemon {id} is already running and unchanged"
                                                );
                                            } else {
                                                info!(
                                                    "Daemon {id} is already running, use --force to restart"
                                                );
                                            }
                                        }
                                    }
                                }
                                Err(e) => {
                                    any_failed = true;
                                    failed.push((id.clone(), e.to_string()));
                                }
                            }
                            pending_job_updates.push(PendingJobUpdate {
                                job: job.clone(),
                                id: id.clone(),
                                run_result,
                            });
                        }
                        Err(e) => {
                            error!("Task panicked: {e}");
                            any_failed = true;
                        }
                    }
                }

                // Daemons from this level become visible to later levels if they
                // either started successfully now or were already running.
                for (id, ports) in successful_this_level {
                    resolved_ports_map.insert(id, ports);
                }
                // If any daemon in this level failed, abort starting dependents
                if any_failed {
                    if !is_last_level {
                        error!("Dependency failed, aborting remaining starts");
                    }
                    break;
                }
            }
        }

        // Then, handle ad-hoc daemons (no dependency resolution needed)
        if !any_failed && !adhoc_ids.is_empty() {
            let mut tasks = Vec::new();
            for id in adhoc_ids {
                // Started even when running, as config daemons are above.
                if let Some(adhoc_daemon) = adhoc_daemons.get(&id) {
                    if let Some(ref cmd) = adhoc_daemon.cmd {
                        let is_explicit = explicitly_requested.contains(&id);
                        let task = Self::spawn_adhoc_start_task(
                            id,
                            cmd.clone(),
                            adhoc_daemon,
                            is_explicit,
                            &opts,
                        );
                        tasks.push(task);
                    } else {
                        let reason =
                            format!("Ad-hoc daemon {id} has no saved command, cannot restart");
                        warn!("{reason}");
                        any_failed = true;
                        failed.push((id, reason));
                    }
                } else {
                    let reason = not_startable_reason(&id, unstartable.contains(&id));
                    warn!("{reason}");
                    any_failed = true;
                    failed.push((id, reason));
                }
            }

            // Wait for all ad-hoc daemons to complete
            for task in tasks {
                match task.await {
                    Ok(result) => {
                        let SpawnTaskResult {
                            id,
                            job,
                            run_result,
                            ..
                        } = result;
                        match &run_result {
                            Ok(rr) if rr.started => {
                                successful_daemons.push((
                                    id.clone(),
                                    rr.start_time,
                                    rr.resolved_ports.clone(),
                                ));
                            }
                            Ok(rr) => {
                                if let Some(code) = rr.exit_code {
                                    any_failed = true;
                                    failed.push((id.clone(), failure_reason(rr, code)));
                                } else if explicitly_requested.contains(&id) {
                                    info!(
                                        "Ad-hoc daemon {id} is already running, use --force to restart"
                                    );
                                }
                            }
                            Err(e) => {
                                any_failed = true;
                                failed.push((id.clone(), e.to_string()));
                            }
                        }
                        pending_job_updates.push(PendingJobUpdate {
                            job: job.clone(),
                            id: id.clone(),
                            run_result,
                        });
                    }
                    Err(e) => {
                        error!("Task panicked: {e}");
                        any_failed = true;
                    }
                }
            }
        }

        Ok(StartResult {
            started: successful_daemons,
            any_failed,
            failed,
            pending_job_updates,
        })
    }

    /// Open a dedicated IPC connection for a parallel task.
    ///
    /// The wire protocol has no request IDs, so a connection can only carry one
    /// in-flight request at a time. Tasks that run concurrently (parallel
    /// start/stop within a dependency level) must therefore each use their own
    /// connection — sharing one would mis-attribute responses between daemons
    /// (e.g. a ready daemon reported as failed with another daemon's exit code).
    async fn connect_dedicated() -> Result<Self> {
        // The caller already connected once, so the supervisor is running —
        // no autostart needed.
        Self::connect(false).await
    }

    /// Spawn a task to start a single daemon
    ///
    /// This encapsulates the start logic for one daemon, allowing parallel execution
    /// within the same dependency level. It handles:
    /// - Command parsing
    /// - Config merging (CLI options override config file)
    /// - IPC communication with supervisor
    ///
    /// Each task uses its own dedicated IPC connection so concurrent responses
    /// are attributed deterministically (see [`Self::connect_dedicated`]).
    fn spawn_start_task(
        id: DaemonId,
        daemon_config: &PitchforkTomlDaemon,
        is_explicitly_requested: bool,
        opts: &StartOptions,
    ) -> tokio::task::JoinHandle<SpawnTaskResult> {
        // Build options with force only if explicitly requested
        let mut start_opts = opts.clone();
        start_opts.force = opts.force && is_explicitly_requested;
        start_opts.if_changed = opts.if_changed && is_explicitly_requested;

        let daemon_config = daemon_config.clone();
        let quiet = opts.quiet;

        tokio::spawn(async move {
            let run_opts = match build_run_options(&id, &daemon_config, Some(&start_opts)).await {
                Ok(opts) => opts,
                Err(e) => {
                    return SpawnTaskResult {
                        id,
                        job: None,
                        run_result: Err(miette::miette!("Failed to parse command: {e}")),
                    };
                }
            };

            let check_type = ready_check_type(&run_opts);

            let job = if !quiet {
                let job = create_ready_check_job(&id, &check_type);
                Some(job)
            } else {
                None
            };

            // Start streaming logs for this daemon
            let (log_stop_tx, log_handle) = if let Some(ref job) = job {
                let (tx, handle) = stream_startup_logs(&id, job.clone());
                (Some(tx), Some(handle))
            } else {
                (None, None)
            };

            let result = match Self::connect_dedicated().await {
                Ok(ipc) => ipc.run(run_opts).await,
                Err(e) => Err(e),
            };

            // Stop log streaming and wait for the task to fully exit
            if let Some(tx) = &log_stop_tx {
                let _ = tx.send(true);
            }
            if let Some(handle) = log_handle {
                let _ = handle.await;
            }

            SpawnTaskResult {
                id,
                job,
                run_result: result,
            }
        })
    }

    /// Spawn a task to start an ad-hoc daemon using saved command
    ///
    /// This handles restarting ad-hoc daemons that were originally started
    /// via `pitchfork run` command. `saved` is the daemon's record, whose
    /// settings from that run apply again unless `opts` overrides them.
    ///
    /// Each task uses its own dedicated IPC connection so concurrent responses
    /// are attributed deterministically (see [`Self::connect_dedicated`]).
    fn spawn_adhoc_start_task(
        id: DaemonId,
        cmd: Vec<String>,
        saved: &crate::daemon::Daemon,
        is_explicitly_requested: bool,
        opts: &StartOptions,
    ) -> tokio::task::JoinHandle<SpawnTaskResult> {
        let force = opts.force && is_explicitly_requested;
        let dir = saved.dir.clone().unwrap_or_default();
        let env = saved.env.clone();
        // Readiness flags replace how the daemon was waited for; without any,
        // it is waited for the way `pitchfork run` was asked to.
        let ready_flags = opts.delay.is_some()
            || opts.output.is_some()
            || opts.http.is_some()
            || opts.port.is_some()
            || opts.cmd.is_some();
        let (delay, output, http, port, ready_cmd) = if ready_flags {
            (
                opts.delay,
                opts.output.clone().map(ReadyOutput::new),
                merge_ready_http_override(None, opts.http.clone()),
                opts.port.map(ReadyPort::new),
                opts.cmd.clone().map(ReadyCmd::new),
            )
        } else {
            (
                saved.ready_delay,
                saved.ready_output.clone(),
                saved.ready_http.clone(),
                saved_ready_port(saved),
                saved.ready_cmd.clone(),
            )
        };
        let health_cmd =
            merge_health_cmd_override(saved.health_cmd.clone(), opts.health_cmd.clone());
        let health_http =
            merge_health_http_override(saved.health_http.clone(), opts.health_http.clone());
        let health_port = merge_health_port_override(saved.health_port.clone(), opts.health_port);
        // `restart` offers no flags for these, so they stay as `run` set them;
        // `start` may override the expected ports or the bump, each on its own.
        let saved_port = saved.port.clone().unwrap_or_default();
        let port_config = crate::config_types::PortConfig::from_parts(
            opts.expected_port.clone().unwrap_or(saved_port.expect),
            opts.auto_bump_port.unwrap_or(saved_port.bump),
            saved_port.step,
        );
        let retry = opts.retry.unwrap_or(saved.retry);
        let shell_pid = opts.shell_pid;
        let quiet = opts.quiet;

        tokio::spawn(async move {
            let mut run_opts = RunOptions {
                id: id.clone(),
                cmd,
                force,
                shell_pid,
                dir: crate::config_types::Dir(dir),
                retry,
                ready_delay: delay,
                ready_output: output,
                ready_http: http,
                ready_port: port,
                ready_cmd,
                health_cmd,
                health_http,
                health_port,
                port: port_config,
                replaces_ready_checks: ready_flags,
                wait_ready: true,
                env,
                watch: vec![],
                watch_base_dir: None,
                mise: None,
                slug: None,
                proxy: None,
                // Only part of the saved record: what it leaves unset is kept.
                replaces_saved_record: false,
                ..RunOptions::default()
            };
            if should_inject_default_ready_delay(&run_opts) {
                run_opts.ready_delay = Some(
                    match crate::settings::settings().general_ready_delay_secs() {
                        Ok(delay) => delay,
                        Err(e) => {
                            return SpawnTaskResult {
                                id,
                                job: None,
                                run_result: Err(miette::miette!("{e}")),
                            };
                        }
                    },
                );
            }

            let check_type = ready_check_type(&run_opts);

            let job = if !quiet {
                let job = create_ready_check_job(&id, &check_type);
                Some(job)
            } else {
                None
            };

            // Start streaming logs for this daemon
            let (log_stop_tx, log_handle) = if let Some(ref job) = job {
                let (tx, handle) = stream_startup_logs(&id, job.clone());
                (Some(tx), Some(handle))
            } else {
                (None, None)
            };

            let result = match Self::connect_dedicated().await {
                Ok(ipc) => ipc.run(run_opts).await,
                Err(e) => Err(e),
            };

            // Stop log streaming and wait for the task to fully exit
            if let Some(tx) = &log_stop_tx {
                let _ = tx.send(true);
            }
            if let Some(handle) = log_handle {
                let _ = handle.await;
            }

            SpawnTaskResult {
                id,
                job,
                run_result: result,
            }
        })
    }

    /// Spawn a task to stop a single daemon
    ///
    /// Similar to spawn_start_task, this allows parallel stopping of daemons
    /// within the same dependency level, on a dedicated IPC connection
    /// (see [`Self::connect_dedicated`]).
    fn spawn_stop_task(id: DaemonId) -> tokio::task::JoinHandle<(DaemonId, Result<()>)> {
        tokio::spawn(async move {
            let result = match Self::connect_dedicated().await {
                Ok(ipc) => ipc.stop(id.clone()).await.map(|_| ()),
                Err(e) => Err(e),
            };
            (id, result)
        })
    }
    // =========================================================================
    // Single-daemon operations (shared by CLI, TUI, and Web UI)
    // =========================================================================

    /// Start a single daemon with configuration from pitchfork.toml.
    ///
    /// Handles:
    /// - ID resolution
    /// - Config reading and command parsing
    /// - `RunOptions` construction with correct defaults (`wait_ready=true`, `ready_delay=Some(3)`)
    /// - IPC communication with supervisor
    ///
    /// `overrides` can be used by the CLI to override config defaults with command-line flags.
    /// Web callers pass `None` to use pure config defaults.
    pub async fn start_daemon(
        &self,
        id: &DaemonId,
        overrides: Option<&StartOptions>,
    ) -> Result<RunResult> {
        let pt = PitchforkToml::all_merged_all_namespaces().await?;
        // Claimed with everything it depends on, as `start_daemons` does, so
        // starting it here keeps the same daemons out of idle shutdown.
        let claimed: Vec<DaemonId> = resolve_dependencies(std::slice::from_ref(id), &pt.daemons)
            .map(|order| order.levels.into_iter().flatten().collect())
            .unwrap_or_else(|_| vec![id.clone()]);

        let mut daemon_config = pt
            .daemons
            .get(id)
            .cloned()
            .ok_or_else(|| miette::miette!("Daemon config not found for {id}"))?;

        // Render Tera templates and merge top-level env (per-daemon wins).
        // Building the context reads configuration and derives hostnames, so it
        // runs on a blocking worker rather than on the caller's runtime.
        daemon_config = {
            let id = id.clone();
            tokio::task::spawn_blocking(move || {
                render_daemon_config(&id, &mut daemon_config, &pt).map(|()| daemon_config)
            })
            .await
            .map_err(|e| miette::miette!("template rendering task failed: {e}"))??
        };

        let run_opts = build_run_options(id, &daemon_config, overrides)
            .await
            .map_err(|e| miette::miette!("{e}"))?;

        if overrides.is_none_or(|o| o.proxy_idle.is_none()) {
            self.claim_daemons(&claimed).await?;
        }
        self.run(run_opts).await
    }

    /// Restart a single daemon by stopping then starting it.
    ///
    /// Stop errors are ignored (daemon may not be running).
    pub async fn restart_daemon(
        &self,
        id: &DaemonId,
        overrides: Option<&StartOptions>,
    ) -> Result<RunResult> {
        let _ = self.stop(id.clone()).await;
        self.start_daemon(id, overrides).await
    }

    /// Stop daemons by ID with dependency resolution
    ///
    /// Handles:
    /// - ID resolution (short ID to qualified ID based on current directory)
    /// - Dependency resolution (stops dependents first, in reverse order)
    /// - Ad-hoc daemon handling (no dependencies)
    /// - Parallel execution within dependency levels
    pub async fn stop_daemons(self: &Arc<Self>, ids: &[DaemonId]) -> Result<StopResult> {
        // Daemons a stop has something to do for.
        let mut running_daemons: HashSet<DaemonId> =
            self.stoppable_among(ids).await?.into_iter().collect();
        // A daemon between retries has no PID, so it is not in the list above,
        // but an attempt may still be started for it — by the start that is
        // waiting on it or by the retry checker. Stopping it has to end those
        // rather than report that there is nothing running. (A daemon being
        // restarted is on its way back too; `stoppable_among` includes it,
        // and stopping it cancels the restart.)
        running_daemons.extend(
            crate::state_file::StateFile::get()
                .daemons
                .iter()
                .filter(|(_, d)| {
                    d.pid.is_none() && d.status.is_errored() && d.retry_count < d.retry.count()
                })
                .map(|(id, _)| id.clone()),
        );

        // Filter to only running daemons
        let requested_ids: Vec<DaemonId> = ids
            .iter()
            .filter(|id| {
                if !running_daemons.contains(*id) {
                    warn!("Daemon {id} is not running");
                    false
                } else {
                    true
                }
            })
            .cloned()
            .collect();

        if requested_ids.is_empty() {
            info!("No running daemons to stop");
            return Ok(StopResult { any_failed: false });
        }

        let mut any_failed = false;

        // Use shared reverse dependency ordering
        let ids = requested_ids.clone();
        let stop_levels =
            match tokio::task::spawn_blocking(move || compute_reverse_stop_order(&ids)).await {
                Ok(levels) => levels,
                // Stopping everything at once still stops everything.
                Err(e) => {
                    warn!("computing the stop order panicked: {e}");
                    vec![requested_ids.clone()]
                }
            };

        for level in stop_levels {
            // Filter to only running daemons in this level
            let to_stop: Vec<DaemonId> = level
                .into_iter()
                .filter(|id| running_daemons.contains(id))
                .collect();

            if to_stop.is_empty() {
                continue;
            }

            // Stop all daemons in this level concurrently
            let mut tasks = Vec::new();
            for id in to_stop {
                let task = Self::spawn_stop_task(id);
                tasks.push(task);
            }

            // Wait for all stops in this level to complete
            for task in tasks {
                match task.await {
                    Ok((id, Ok(()))) => {
                        debug!("Successfully stopped daemon {id}");
                    }
                    Ok((id, Err(e))) => {
                        error!("Failed to stop daemon {id}: {e}");
                        any_failed = true;
                    }
                    Err(e) => {
                        error!("Stop task panicked: {e}");
                        any_failed = true;
                    }
                }
            }
        }

        Ok(StopResult { any_failed })
    }

    /// Run a one-off daemon (not from config)
    pub async fn run_adhoc(
        &self,
        id: DaemonId,
        cmd: Vec<String>,
        dir: PathBuf,
        opts: StartOptions,
    ) -> Result<RunResult> {
        let mut run_opts = RunOptions {
            id,
            cmd,
            shell_pid: opts.shell_pid,
            force: opts.force,
            dir: crate::config_types::Dir(dir),
            retry: opts.retry.unwrap_or_default(),
            ready_delay: opts.delay,
            ready_output: opts.output.map(ReadyOutput::new),
            ready_http: merge_ready_http_override(None, opts.http),
            ready_port: opts.port.map(ReadyPort::new),
            ready_cmd: opts.cmd.clone().map(ReadyCmd::new),
            health_cmd: opts.health_cmd.clone().map(HealthCmd::new),
            health_http: opts.health_http.clone().map(HealthHttp::new),
            health_port: opts.health_port.map(HealthPort::new),
            port: crate::config_types::PortConfig::from_parts(
                opts.expected_port.unwrap_or_default(),
                opts.auto_bump_port.unwrap_or_default(),
                None,
            ),
            wait_ready: true,
            mise: None,
            slug: None,
            proxy: None,
            // An ad-hoc run is the whole daemon: nothing a config daemon of
            // the same id set carries over.
            replaces_saved_record: true,
            ..RunOptions::default()
        };
        if should_inject_default_ready_delay(&run_opts) {
            run_opts.ready_delay = Some(
                crate::settings::settings()
                    .general_ready_delay_secs()
                    .map_err(|e| miette::miette!("{e}"))?,
            );
        }

        // Only the run's own ID: an ad-hoc command starts nothing it depends
        // on and declares no `depends`, so a configured daemon of the same
        // name does not make that daemon's dependencies explicit.
        self.claim_daemons(std::slice::from_ref(&run_opts.id))
            .await?;
        self.run(run_opts).await
    }
}

/// Resolve the project base directory from a config file path.
///
/// For `.config/pitchfork.toml` and `.config/pitchfork.local.toml`, the project
/// directory is the grandparent (i.e. the directory containing `.config/`).
/// For all other config files, it is the parent directory.
pub fn resolve_config_base_dir(config_path: Option<&Path>) -> PathBuf {
    config_path
        .and_then(project_dir_for_config)
        .unwrap_or_else(|| crate::env::CWD.to_path_buf())
}

/// Resolve the working directory for a daemon.
///
/// If `dir` is set in config, resolve it relative to the project base directory.
/// Otherwise, use the project base directory directly.
///
/// When `user` is provided, a leading `~` in `dir` expands to that user's home
/// directory (matching Unix semantics for the daemon's effective user). When
/// `user` is `None`, `~` expands to the supervisor's home.
pub fn resolve_daemon_dir(
    dir: Option<&str>,
    config_path: Option<&Path>,
    user: Option<&str>,
) -> PathBuf {
    let base_dir = resolve_config_base_dir(config_path);
    match dir {
        Some(d) => base_dir.join(crate::env::expand_tilde_for_user(d, user)),
        None => base_dir,
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use crate::env;

    use super::*;

    fn saved_with_ports(
        configured: Option<u16>,
        checked: Option<u16>,
        expected: &[u16],
        resolved: &[u16],
    ) -> crate::daemon::Daemon {
        crate::daemon::Daemon {
            configured_ready_port: configured.map(ReadyPort::new),
            ready_port: checked.map(ReadyPort::new),
            port: (!expected.is_empty()).then(|| crate::config_types::PortConfig {
                expect: expected.to_vec(),
                ..Default::default()
            }),
            resolved_port: resolved.to_vec(),
            ..Default::default()
        }
    }

    #[test]
    fn saved_ready_port_prefers_the_port_as_given() {
        let saved = saved_with_ports(Some(3000), Some(3004), &[3000], &[3004]);
        assert_eq!(saved_ready_port(&saved), Some(ReadyPort::new(3000)));
    }

    #[test]
    fn saved_ready_port_falls_back_to_an_older_record_s_checked_port() {
        // No expected ports: the checked port is the one given.
        let saved = saved_with_ports(None, Some(8080), &[], &[]);
        assert_eq!(saved_ready_port(&saved), Some(ReadyPort::new(8080)));
        // Expected ports that were not bumped.
        let saved = saved_with_ports(None, Some(3000), &[3000], &[3000]);
        assert_eq!(saved_ready_port(&saved), Some(ReadyPort::new(3000)));
    }

    #[test]
    fn saved_ready_port_drops_an_older_record_s_ambiguous_bumped_port() {
        // `--port 3000` bumped to 3001, or `--port 3001` given as it is: the
        // two runs leave the same record, so neither port is assumed.
        let saved = saved_with_ports(None, Some(3001), &[3000], &[3001]);
        assert_eq!(saved_ready_port(&saved), None);
        let saved = saved_with_ports(None, Some(4003), &[3000, 4000], &[3003, 4003]);
        assert_eq!(saved_ready_port(&saved), None);
    }

    #[test]
    fn saved_ready_port_keeps_an_older_record_s_port_outside_the_bumped_ones() {
        let saved = saved_with_ports(None, Some(8080), &[3000], &[3001]);
        assert_eq!(saved_ready_port(&saved), Some(ReadyPort::new(8080)));
    }

    #[test]
    fn saved_ready_port_is_none_without_a_ready_port() {
        let saved = saved_with_ports(None, None, &[3000], &[3004]);
        assert_eq!(saved_ready_port(&saved), None);
    }

    fn saved_daemon(
        name: &str,
        set: impl FnOnce(&mut crate::daemon::Daemon),
    ) -> crate::daemon::Daemon {
        let mut d = crate::daemon::Daemon {
            id: DaemonId::new("global", name),
            cmd: Some(vec!["sleep".to_string(), "60".to_string()]),
            ..Default::default()
        };
        set(&mut d);
        d
    }

    fn config_with(names: &[&str]) -> PitchforkToml {
        let mut pt = PitchforkToml::new(PathBuf::from("pitchfork.toml"));
        for &name in names {
            pt.daemons.insert(
                DaemonId::new("global", name),
                PitchforkTomlDaemon::default(),
            );
        }
        pt
    }

    #[test]
    fn only_stopped_records_made_by_run_are_started_from_their_command() {
        let pt = config_with(&["in_config"]);
        let mut adhoc = HashMap::new();
        let unstartable = add_stopped_adhoc_daemons(
            &mut adhoc,
            vec![
                saved_daemon("adhoc", |_| {}),
                saved_daemon("running", |d| d.pid = Some(1234)),
                saved_daemon("no_cmd", |d| d.cmd = None),
                saved_daemon("from_removed_config", |d| {
                    d.watch_base_dir = Some(PathBuf::from("/project"));
                }),
                // A config daemon recorded before `watch_base_dir` was stored.
                saved_daemon("old_cron", |d| d.cron_schedule = Some("0 * * * * *".into())),
                saved_daemon("in_config", |_| {}),
                saved_daemon("unused", |d| d.id = DaemonId::pitchfork()),
            ],
            &pt,
        );

        assert_eq!(
            adhoc.keys().cloned().collect::<Vec<_>>(),
            vec![DaemonId::new("global", "adhoc")]
        );
        let mut unstartable: Vec<_> = unstartable.into_iter().collect();
        unstartable.sort();
        let mut expected = vec![
            DaemonId::new("global", "running"),
            DaemonId::new("global", "no_cmd"),
            DaemonId::new("global", "from_removed_config"),
            DaemonId::new("global", "old_cron"),
            DaemonId::new("global", "in_config"),
            DaemonId::pitchfork(),
        ];
        expected.sort();
        assert_eq!(unstartable, expected);
    }

    #[test]
    fn a_running_daemon_is_kept_over_its_stopped_record() {
        let running = saved_daemon("adhoc", |d| d.pid = Some(1234));
        let mut adhoc = HashMap::from([(running.id.clone(), running)]);
        add_stopped_adhoc_daemons(
            &mut adhoc,
            vec![saved_daemon("adhoc", |d| {
                d.cmd = Some(vec!["other".into()])
            })],
            &config_with(&[]),
        );
        assert_eq!(adhoc[&DaemonId::new("global", "adhoc")].pid, Some(1234));
    }

    #[test]
    fn records_are_asked_for_only_for_daemons_with_nothing_to_start_from() {
        let pt = config_with(&["configured"]);
        let running = saved_daemon("running", |d| d.pid = Some(1234));
        let adhoc = HashMap::from([(running.id.clone(), running)]);
        let configured = DaemonId::new("global", "configured");
        let running_id = DaemonId::new("global", "running");
        let unknown = DaemonId::new("global", "unknown");

        assert!(
            ids_without_a_source(&[configured.clone(), running_id.clone()], &pt, &adhoc).is_empty()
        );
        assert_eq!(
            ids_without_a_source(&[configured, unknown.clone(), running_id], &pt, &adhoc),
            vec![unknown]
        );
    }

    #[test]
    fn a_record_in_state_is_not_reported_as_missing() {
        let id = DaemonId::new("global", "removed");
        assert!(not_startable_reason(&id, true).contains("is in state"));
        assert!(not_startable_reason(&id, false).contains("not found in config or state"));
    }

    #[test]
    fn http_override_preserves_configured_status_codes() {
        let configured = Some(ReadyHttp {
            url: "http://localhost:3000/original".to_string(),
            status: vec![401],
            timeout: None,
        });

        let ready_http =
            merge_ready_http_override(configured, Some("http://localhost:3000/health".to_string()))
                .unwrap();

        assert_eq!(ready_http.url, "http://localhost:3000/health");
        assert_eq!(ready_http.status, vec![401]);
        assert!(ready_http.accepts_status(401));
        assert!(!ready_http.accepts_status(200));
    }

    #[tokio::test]
    async fn build_run_options_preserves_ready_http_status_for_cli_http_override() {
        let id = DaemonId::try_new("project", "api").unwrap();
        let daemon_config = PitchforkTomlDaemon {
            run: "echo ready".into(),
            ready_http: Some(ReadyHttp {
                url: "http://localhost:3000/original".to_string(),
                status: vec![401],
                timeout: None,
            }),
            ..PitchforkTomlDaemon::default()
        };
        let opts = StartOptions {
            http: Some("http://localhost:3000/health".to_string()),
            ..StartOptions::default()
        };

        let run_opts = build_run_options(&id, &daemon_config, Some(&opts))
            .await
            .unwrap();
        let ready_http = run_opts.ready_http.unwrap();

        assert_eq!(ready_http.url, "http://localhost:3000/health");
        assert_eq!(ready_http.status, vec![401]);
    }

    #[test]
    fn config_hash_ignores_what_does_not_redefine_a_daemon() {
        let options = |daemons: &str, archive_hook: &str| RunOptions {
            depends: vec![DaemonId::try_new("project", "db").unwrap()],
            deferred_template_context: Some(format!(r#"{{"daemons":{{{daemons}}}}}"#)),
            archive_hook: Some(archive_hook.to_string()),
            ..RunOptions::default()
        };
        let db = r#""db":{"id":"project/db","port":5432}"#;
        let own = r#""api":{"id":"project/api","port":8080}"#;
        let first = config_hash(&options(db, "gzip")).unwrap();

        // Once it has run, the daemon's own ports are in the context too
        let again = options(&format!("{own},{db}"), "zstd");
        assert_eq!(config_hash(&again).unwrap(), first);

        let moved = options(&db.replace("5432", "5433"), "gzip");
        assert_ne!(config_hash(&moved).unwrap(), first);
    }

    #[tokio::test]
    async fn build_run_options_resolves_global_mise_for_supervisor() {
        let id = DaemonId::try_new("project", "api").unwrap();
        let daemon_config = PitchforkTomlDaemon {
            run: "echo ready".into(),
            ..PitchforkTomlDaemon::default()
        };

        let run_opts = build_run_options(&id, &daemon_config, None).await.unwrap();

        assert_eq!(
            run_opts.mise,
            Some(crate::settings::settings().general.mise)
        );
    }

    #[tokio::test]
    async fn build_run_options_resolves_mise_from_daemon_project() {
        run_project_mise_test_in_sanitized_child("project").await;
    }

    #[tokio::test]
    async fn build_run_options_resolves_mise_from_daemon_dot_config() {
        run_project_mise_test_in_sanitized_child("dot-config").await;
    }

    #[tokio::test]
    async fn build_run_options_passes_project_mise_bin() {
        run_sanitized_child(
            "ipc::batch::tests::build_run_options_passes_project_mise_bin_in_sanitized_child",
            "project-mise-bin-sanitized-child-ran",
            "project",
        )
        .await;
    }

    #[tokio::test]
    async fn build_run_options_passes_project_mise_bin_in_sanitized_child() {
        if std::env::var("PITCHFORK_TEST_PROJECT_MISE_MODE").is_err() {
            return;
        }
        eprintln!("project-mise-bin-sanitized-child-ran");

        let project = tempfile::tempdir().unwrap();
        let config_path = project.path().join("pitchfork.toml");
        let mise_bin = project.path().join("bin").join("mise");
        tokio::fs::write(
            &config_path,
            format!(
                "[settings.general]\nmise_bin = {:?}\n",
                mise_bin.to_string_lossy()
            ),
        )
        .await
        .unwrap();

        let id = DaemonId::try_new("other-project", "api").unwrap();
        let daemon = |mise| PitchforkTomlDaemon {
            run: "echo ready".into(),
            path: Some(config_path.clone()),
            mise,
            ..PitchforkTomlDaemon::default()
        };

        // `mise = true` on the daemon used to skip reading the project
        // settings altogether.
        let run_opts = build_run_options(&id, &daemon(Some(true)), None)
            .await
            .unwrap();
        assert_eq!(run_opts.mise_bin, Some(mise_bin));

        // Not run under mise: there is no binary to hand over.
        let run_opts = build_run_options(&id, &daemon(Some(false)), None)
            .await
            .unwrap();
        assert_eq!(run_opts.mise_bin, None);
    }

    #[tokio::test]
    async fn project_mise_options_reads_the_daemon_project() {
        run_sanitized_child(
            "ipc::batch::tests::project_mise_options_reads_the_daemon_project_in_sanitized_child",
            "project-mise-options-sanitized-child-ran",
            "project",
        )
        .await;
    }

    #[test]
    fn project_mise_options_reads_the_daemon_project_in_sanitized_child() {
        if std::env::var("PITCHFORK_TEST_PROJECT_MISE_MODE").is_err() {
            return;
        }
        eprintln!("project-mise-options-sanitized-child-ran");

        let project = tempfile::tempdir().unwrap();
        let config_path = project.path().join("pitchfork.toml");
        let project_dir = resolve_config_base_dir(Some(&config_path));
        std::fs::write(
            &config_path,
            "[settings.general]\nmise = true\nmise_bin = \"tools/mise\"\n",
        )
        .unwrap();
        let daemon = |mise| PitchforkTomlDaemon {
            run: "echo ready".into(),
            path: Some(config_path.clone()),
            mise,
            ..PitchforkTomlDaemon::default()
        };

        // The project's `general.mise`, and its relative mise_bin from the
        // project's directory.
        assert_eq!(
            project_mise_options(&daemon(None)),
            (true, Some(project_dir.join("tools/mise")))
        );
        // A daemon turning mise off has no binary to hand over.
        assert_eq!(project_mise_options(&daemon(Some(false))), (false, None));
    }

    async fn run_project_mise_test_in_sanitized_child(mode: &str) {
        run_sanitized_child(
            "ipc::batch::tests::build_run_options_resolves_mise_in_sanitized_child",
            "project-mise-sanitized-child-ran",
            mode,
        )
        .await;
    }

    /// Run `test` in a child test process without the environment overrides
    /// that would take precedence over the project's settings file.
    async fn run_sanitized_child(test: &str, sentinel: &str, mode: &str) {
        let output = tokio::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", test, "--nocapture"])
            .env("PITCHFORK_TEST_PROJECT_MISE_MODE", mode)
            .env_remove("PITCHFORK_MISE")
            .env_remove("PITCHFORK_MISE_BIN")
            .output()
            .await
            .unwrap();

        assert!(
            output.status.success(),
            "sanitized child failed:\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            String::from_utf8_lossy(&output.stderr).contains(sentinel),
            "sanitized child test did not run:\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[tokio::test]
    async fn build_run_options_resolves_mise_in_sanitized_child() {
        let Ok(mode) = std::env::var("PITCHFORK_TEST_PROJECT_MISE_MODE") else {
            return;
        };
        eprintln!("project-mise-sanitized-child-ran");

        let project = tempfile::tempdir().unwrap();
        let config_dir = match mode.as_str() {
            "project" => project.path().to_path_buf(),
            "dot-config" => {
                let config_dir = project.path().join(".config");
                tokio::fs::create_dir(&config_dir).await.unwrap();
                config_dir
            }
            _ => panic!("unknown project mise test mode: {mode}"),
        };
        let config_path = config_dir.join("pitchfork.toml");
        let project_mise = !crate::settings::settings().general.mise;
        tokio::fs::write(
            &config_path,
            format!("[settings.general]\nmise = {project_mise}\n"),
        )
        .await
        .unwrap();

        let id = DaemonId::try_new("other-project", "api").unwrap();
        let daemon_config = PitchforkTomlDaemon {
            run: "echo ready".into(),
            path: Some(config_path),
            ..PitchforkTomlDaemon::default()
        };

        let run_opts = build_run_options(&id, &daemon_config, None).await.unwrap();

        assert_eq!(run_opts.mise, Some(project_mise));
    }

    #[tokio::test]
    async fn build_run_options_preserves_daemon_mise_override() {
        let id = DaemonId::try_new("project", "api").unwrap();
        let daemon_config = PitchforkTomlDaemon {
            run: "echo ready".into(),
            mise: Some(!crate::settings::settings().general.mise),
            ..PitchforkTomlDaemon::default()
        };

        let run_opts = build_run_options(&id, &daemon_config, None).await.unwrap();

        assert_eq!(run_opts.mise, daemon_config.mise);
    }

    #[tokio::test]
    async fn build_run_options_falls_back_to_global_ready_delay() {
        let id = DaemonId::try_new("project", "api").unwrap();
        let daemon_config = PitchforkTomlDaemon {
            run: "echo ready".into(),
            ..PitchforkTomlDaemon::default()
        };

        let run_opts = build_run_options(&id, &daemon_config, None).await.unwrap();

        assert_eq!(
            run_opts.ready_delay,
            Some(crate::settings::settings().general_ready_delay().as_secs())
        );
    }

    #[tokio::test]
    async fn build_run_options_preserves_daemon_ready_delay_override() {
        let id = DaemonId::try_new("project", "api").unwrap();
        let daemon_config = PitchforkTomlDaemon {
            run: "echo ready".into(),
            ready_delay: Some(5),
            ..PitchforkTomlDaemon::default()
        };

        let run_opts = build_run_options(&id, &daemon_config, None).await.unwrap();

        assert_eq!(run_opts.ready_delay, Some(5));
    }

    #[tokio::test]
    async fn build_run_options_skips_default_delay_for_configured_ready_checks() {
        let id = DaemonId::try_new("project", "api").unwrap();
        let configured_checks = [
            PitchforkTomlDaemon {
                run: "echo ready".into(),
                ready_output: Some(ReadyOutput::new("ready")),
                ..PitchforkTomlDaemon::default()
            },
            PitchforkTomlDaemon {
                run: "echo ready".into(),
                ready_http: Some(ReadyHttp::new("http://localhost/health")),
                ..PitchforkTomlDaemon::default()
            },
            PitchforkTomlDaemon {
                run: "echo ready".into(),
                ready_port: Some(ReadyPort::new(3000)),
                ..PitchforkTomlDaemon::default()
            },
            PitchforkTomlDaemon {
                run: "echo ready".into(),
                ready_cmd: Some(ReadyCmd::new("true")),
                ..PitchforkTomlDaemon::default()
            },
        ];

        for daemon_config in configured_checks {
            let run_opts = build_run_options(&id, &daemon_config, None).await.unwrap();
            assert_eq!(run_opts.ready_delay, None);
        }
    }

    #[tokio::test]
    async fn build_run_options_skips_default_delay_for_cli_ready_check_overrides() {
        let id = DaemonId::try_new("project", "api").unwrap();
        let daemon_config = PitchforkTomlDaemon {
            run: "echo ready".into(),
            ..PitchforkTomlDaemon::default()
        };
        let cli_overrides = [
            StartOptions {
                output: Some("ready".to_string()),
                ..StartOptions::default()
            },
            StartOptions {
                http: Some("http://localhost/health".to_string()),
                ..StartOptions::default()
            },
            StartOptions {
                port: Some(3000),
                ..StartOptions::default()
            },
            StartOptions {
                cmd: Some("true".to_string()),
                ..StartOptions::default()
            },
        ];

        for overrides in &cli_overrides {
            let run_opts = build_run_options(&id, &daemon_config, Some(overrides))
                .await
                .unwrap();
            assert_eq!(run_opts.ready_delay, None);
        }
    }

    #[tokio::test]
    async fn build_run_options_resolves_ready_delay_from_daemon_project() {
        const CHILD_SENTINEL: &str = "project-ready-delay-sanitized-child-ran";
        let output = tokio::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "ipc::batch::tests::build_run_options_resolves_ready_delay_in_sanitized_child",
                "--nocapture",
            ])
            .env(
                "PITCHFORK_TEST_PROJECT_READY_DELAY_MODE",
                "ready-delay-project",
            )
            .env_remove("PITCHFORK_READY_DELAY")
            .output()
            .await
            .unwrap();

        assert!(
            output.status.success(),
            "sanitized child failed:\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            String::from_utf8_lossy(&output.stderr).contains(CHILD_SENTINEL),
            "sanitized child test did not run:\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[tokio::test]
    async fn build_run_options_resolves_ready_delay_in_sanitized_child() {
        let Ok(_mode) = std::env::var("PITCHFORK_TEST_PROJECT_READY_DELAY_MODE") else {
            return;
        };
        eprintln!("project-ready-delay-sanitized-child-ran");

        let project = tempfile::tempdir().unwrap();
        let config_path = project.path().join("pitchfork.toml");
        tokio::fs::write(&config_path, "[settings.general]\nready_delay = \"7s\"\n")
            .await
            .unwrap();

        let id = DaemonId::try_new("other-project", "api").unwrap();
        let daemon_config = PitchforkTomlDaemon {
            run: "echo ready".into(),
            path: Some(config_path),
            ..PitchforkTomlDaemon::default()
        };

        let run_opts = build_run_options(&id, &daemon_config, None).await.unwrap();

        assert_eq!(run_opts.ready_delay, Some(7));
    }

    #[tokio::test]
    async fn build_run_options_rejects_subsecond_ready_delay() {
        const CHILD_SENTINEL: &str = "subsecond-ready-delay-child-ran";
        let output = tokio::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "ipc::batch::tests::build_run_options_rejects_subsecond_ready_delay_in_child",
                "--nocapture",
            ])
            .env(
                "PITCHFORK_TEST_PROJECT_READY_DELAY_MODE",
                "subsecond-ready-delay-project",
            )
            .env_remove("PITCHFORK_READY_DELAY")
            .output()
            .await
            .unwrap();

        assert!(
            output.status.success(),
            "sanitized child failed:\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            String::from_utf8_lossy(&output.stderr).contains(CHILD_SENTINEL),
            "sanitized child test did not run:\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[tokio::test]
    async fn build_run_options_rejects_subsecond_ready_delay_in_child() {
        let Ok(mode) = std::env::var("PITCHFORK_TEST_PROJECT_READY_DELAY_MODE") else {
            return;
        };
        if mode != "subsecond-ready-delay-project" {
            return;
        }
        eprintln!("subsecond-ready-delay-child-ran");

        let project = tempfile::tempdir().unwrap();
        let config_path = project.path().join("pitchfork.toml");
        tokio::fs::write(
            &config_path,
            "[settings.general]\nready_delay = \"500ms\"\n",
        )
        .await
        .unwrap();

        let id = DaemonId::try_new("other-project", "api").unwrap();
        let daemon_config = PitchforkTomlDaemon {
            run: "echo ready".into(),
            path: Some(config_path),
            ..PitchforkTomlDaemon::default()
        };

        let err = build_run_options(&id, &daemon_config, None)
            .await
            .unwrap_err();
        assert!(
            err.contains("whole number of seconds"),
            "unexpected error: {err}"
        );
    }

    #[tokio::test]
    async fn build_run_options_preserves_ready_port_timeout_for_cli_port_override() {
        let id = DaemonId::try_new("project", "api").unwrap();
        let daemon_config = PitchforkTomlDaemon {
            run: "echo ready".into(),
            ready_port: Some(ReadyPort {
                port: Some(3000),
                template: None,
                timeout: Some(Duration::from_secs(45)),
            }),
            ..PitchforkTomlDaemon::default()
        };
        let opts = StartOptions {
            port: Some(4000),
            ..StartOptions::default()
        };

        let run_opts = build_run_options(&id, &daemon_config, Some(&opts))
            .await
            .unwrap();
        let ready_port = run_opts.ready_port.unwrap();

        assert_eq!(ready_port.port, Some(4000));
        assert_eq!(ready_port.timeout, Some(Duration::from_secs(45)));
    }

    #[tokio::test]
    async fn build_run_options_preserves_ready_output_timeout_for_cli_output_override() {
        let id = DaemonId::try_new("project", "api").unwrap();
        let daemon_config = PitchforkTomlDaemon {
            run: "echo ready".into(),
            ready_output: Some(ReadyOutput {
                pattern: "READY".to_string(),
                timeout: Some(Duration::from_secs(45)),
            }),
            ..PitchforkTomlDaemon::default()
        };
        let opts = StartOptions {
            output: Some("DONE".to_string()),
            ..StartOptions::default()
        };

        let run_opts = build_run_options(&id, &daemon_config, Some(&opts))
            .await
            .unwrap();
        let ready_output = run_opts.ready_output.unwrap();

        assert_eq!(ready_output.pattern, "DONE");
        assert_eq!(ready_output.timeout, Some(Duration::from_secs(45)));
    }

    #[test]
    fn test_resolve_daemon_dir_none() {
        // No dir set, config at /projects/myapp/pitchfork.toml -> /projects/myapp
        let result = resolve_daemon_dir(
            None,
            Some(Path::new("/projects/myapp/pitchfork.toml")),
            None,
        );
        assert_eq!(result, PathBuf::from("/projects/myapp"));
    }

    #[test]
    fn test_resolve_daemon_dir_relative() {
        // Relative dir "frontend" from /projects/myapp/pitchfork.toml -> /projects/myapp/frontend
        let result = resolve_daemon_dir(
            Some("frontend"),
            Some(Path::new("/projects/myapp/pitchfork.toml")),
            None,
        );
        assert_eq!(result, PathBuf::from("/projects/myapp/frontend"));
    }

    #[test]
    fn test_resolve_daemon_dir_absolute() {
        // Absolute dir overrides config path entirely
        let result = resolve_daemon_dir(
            Some("/opt/myapp"),
            Some(Path::new("/projects/myapp/pitchfork.toml")),
            None,
        );
        assert_eq!(result, PathBuf::from("/opt/myapp"));
    }

    #[test]
    fn test_resolve_daemon_dir_tilde() {
        let result = resolve_daemon_dir(
            Some("~/projects/myapp"),
            Some(Path::new("/projects/other/pitchfork.toml")),
            None,
        );
        assert_eq!(result, crate::env::HOME_DIR.join("projects/myapp"));
    }

    #[test]
    fn test_resolve_daemon_dir_tilde_with_user() {
        // ~ with a nonexistent user falls back to HOME_DIR.
        let result = resolve_daemon_dir(
            Some("~/data"),
            Some(Path::new("/projects/other/pitchfork.toml")),
            Some("nonexistent_user_xyz"),
        );
        assert_eq!(result, crate::env::HOME_DIR.join("data"));
    }

    #[test]
    fn test_resolve_daemon_dir_tilde_with_current_user() {
        // ~ with the current user expands to their home via passwd lookup.
        let current_user = std::env::var("USER").unwrap_or_else(|_| "root".to_string());
        let expected = crate::env::home_dir_for_effective_user(Some(&current_user)).join("data");
        let result = resolve_daemon_dir(
            Some("~/data"),
            Some(Path::new("/projects/other/pitchfork.toml")),
            Some(&current_user),
        );
        assert_eq!(result, expected);
    }

    #[test]
    fn test_resolve_daemon_dir_no_config_path() {
        // No config path -> defaults to CWD
        let result = resolve_daemon_dir(None, None, None);
        assert_eq!(result, crate::env::CWD.to_path_buf());
    }

    #[test]
    fn test_resolve_daemon_dir_relative_no_config_path() {
        // Relative dir but no config path -> relative to CWD
        let result = resolve_daemon_dir(Some("subdir"), None, None);
        assert_eq!(result, crate::env::CWD.join("subdir"));
    }

    #[test]
    fn test_resolve_daemon_dir_nested_relative() {
        // Nested relative path
        let result = resolve_daemon_dir(
            Some("services/api"),
            Some(Path::new("/projects/myapp/pitchfork.toml")),
            None,
        );
        assert_eq!(result, PathBuf::from("/projects/myapp/services/api"));
    }

    #[test]
    fn test_resolve_daemon_dir_dot_config_none() {
        // .config/pitchfork.toml should resolve to project directory (not .config)
        let result = resolve_daemon_dir(
            None,
            Some(Path::new("/projects/myapp/.config/pitchfork.toml")),
            None,
        );
        assert_eq!(
            result,
            PathBuf::from("/projects/myapp"),
            ".config/pitchfork.toml should resolve to project dir"
        );
    }

    #[test]
    fn test_resolve_daemon_dir_dot_config_local_none() {
        // .config/pitchfork.toml should resolve to project directory (not .config)
        let result = resolve_daemon_dir(
            None,
            Some(Path::new("/projects/myapp/.config/pitchfork.local.toml")),
            None,
        );
        assert_eq!(
            result,
            PathBuf::from("/projects/myapp"),
            ".config/pitchfork.local.toml should resolve to project dir"
        );
    }

    #[test]
    fn test_resolve_daemon_dir_dot_config_relative() {
        // Relative dir from .config/pitchfork.toml -> project dir + relative
        let result = resolve_daemon_dir(
            Some("frontend"),
            Some(Path::new("/projects/myapp/.config/pitchfork.toml")),
            None,
        );
        assert_eq!(
            result,
            PathBuf::from("/projects/myapp/frontend"),
            "Relative dir should resolve from project dir"
        );
    }

    #[test]
    fn test_resolve_daemon_dir_dot_config_local_relative() {
        // Relative dir from .config/pitchfork.toml -> project dir + relative
        let result = resolve_daemon_dir(
            Some("frontend"),
            Some(Path::new("/projects/myapp/.config/pitchfork.local.toml")),
            None,
        );
        assert_eq!(
            result,
            PathBuf::from("/projects/myapp/frontend"),
            "Relative dir should resolve from project dir"
        );
    }

    #[test]
    fn test_resolve_daemon_dir_dot_config_absolute() {
        // Absolute dir overrides project dir
        let result = resolve_daemon_dir(
            Some("/opt/service"),
            Some(Path::new("/projects/myapp/.config/pitchfork.toml")),
            None,
        );
        assert_eq!(
            result,
            PathBuf::from("/opt/service"),
            "Absolute dir should override project dir"
        );
    }

    #[test]
    fn test_resolve_daemon_dir_dot_config_local_absolute() {
        // Absolute dir overrides project dir
        let result = resolve_daemon_dir(
            Some("/opt/service"),
            Some(Path::new("/projects/myapp/.config/pitchfork.local.toml")),
            None,
        );
        assert_eq!(
            result,
            PathBuf::from("/opt/service"),
            "Absolute dir should override project dir"
        );
    }

    #[test]
    fn test_resolve_daemon_dir_global_config_normal() {
        // Global config (~/.config/pitchfork/config.toml) should use normal resolution (parent)
        let global_path = env::PITCHFORK_GLOBAL_CONFIG_USER.as_path();
        let result = resolve_daemon_dir(None, Some(global_path), None);
        assert_eq!(
            result,
            global_path.parent().unwrap(),
            "Global config should use parent directory"
        );
    }
}
