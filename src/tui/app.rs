use crate::Result;
use crate::daemon::Daemon;
use crate::daemon_id::DaemonId;
use crate::daemon_list::{DaemonListEntry, NamespaceFilter};
use crate::ipc::client::IpcClient;
use crate::log_store::LogStore;
use crate::log_store::sqlite::LOG_STORE;
use crate::pitchfork_toml::{
    CronRetrigger, HealthCmd, HealthHttp, HealthPort, PitchforkToml, PitchforkTomlAuto,
    PitchforkTomlCron, PitchforkTomlDaemon, ReadyCmd, ReadyHttp, ReadyOutput, ReadyPort, Retry,
    RunCommand, namespace_from_path,
};
use crate::procs::{PROCS, ProcessStats};
use crate::resources::ResourceSnapshot;
use crate::settings::settings;
use fuzzy_matcher::FuzzyMatcher;
use fuzzy_matcher::skim::SkimMatcherV2;
use indexmap::IndexMap;
use listeners::Listener;
use ratatui::layout::Rect;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

/// Convert character index to byte index for UTF-8 strings
fn char_to_byte_index(s: &str, char_idx: usize) -> usize {
    s.char_indices()
        .nth(char_idx)
        .map(|(i, _)| i)
        .unwrap_or(s.len())
}

/// A snapshot of stats at a point in time
#[derive(Debug, Clone, Copy)]
pub struct StatsSnapshot {
    pub cpu_percent: f32,
    pub memory_bytes: u64,
    pub disk_read_bytes: u64,
    pub disk_write_bytes: u64,
}

impl From<&ProcessStats> for StatsSnapshot {
    fn from(stats: &ProcessStats) -> Self {
        Self {
            cpu_percent: stats.cpu_percent,
            memory_bytes: stats.memory_bytes,
            disk_read_bytes: stats.disk_read_bytes,
            disk_write_bytes: stats.disk_write_bytes,
        }
    }
}

/// Historical stats for a daemon
#[derive(Debug, Clone, Default)]
pub struct StatsHistory {
    pub samples: VecDeque<StatsSnapshot>,
}

impl StatsHistory {
    pub fn push(&mut self, snapshot: StatsSnapshot) {
        self.samples.push_back(snapshot);
        let max_history = settings().tui.stat_history.max(1) as usize;
        while self.samples.len() > max_history {
            self.samples.pop_front();
        }
    }

    pub fn cpu_values(&self) -> Vec<f32> {
        self.samples.iter().map(|s| s.cpu_percent).collect()
    }

    pub fn memory_values(&self) -> Vec<u64> {
        self.samples.iter().map(|s| s.memory_bytes).collect()
    }

    pub fn disk_read_values(&self) -> Vec<u64> {
        self.samples.iter().map(|s| s.disk_read_bytes).collect()
    }

    pub fn disk_write_values(&self) -> Vec<u64> {
        self.samples.iter().map(|s| s.disk_write_bytes).collect()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum View {
    Dashboard,
    Logs,
    Network,
    Resources,
    Help,
    Confirm,
    Details,
    ConfigEditor,
    ConfigFileSelect,
}

/// Edit mode for the config editor
#[derive(Debug, Clone, PartialEq)]
pub enum EditMode {
    Create,
    Edit { original_id: String },
}

/// Form field value types
#[derive(Debug, Clone)]
pub enum FormFieldValue {
    Text(String),
    OptionalText(Option<String>),
    Number(u32),
    OptionalNumber(Option<u64>),
    OptionalPort(Option<ReadyPort>),
    #[allow(dead_code)]
    Boolean(bool),
    OptionalBoolean(Option<bool>),
    AutoBehavior(Vec<PitchforkTomlAuto>),
    Retrigger(CronRetrigger),
    StringList(Vec<String>),
}

/// A form field with metadata
#[derive(Debug, Clone)]
pub struct FormField {
    pub name: &'static str,
    pub label: &'static str,
    pub value: FormFieldValue,
    pub required: bool,
    #[allow(dead_code)]
    pub help_text: &'static str,
    pub error: Option<String>,
    pub editing: bool,
    pub cursor: usize,
}

impl FormField {
    fn text(name: &'static str, label: &'static str, help: &'static str, required: bool) -> Self {
        Self {
            name,
            label,
            value: FormFieldValue::Text(String::new()),
            required,
            help_text: help,
            error: None,
            editing: false,
            cursor: 0,
        }
    }

    fn optional_text(name: &'static str, label: &'static str, help: &'static str) -> Self {
        Self {
            name,
            label,
            value: FormFieldValue::OptionalText(None),
            required: false,
            help_text: help,
            error: None,
            editing: false,
            cursor: 0,
        }
    }

    fn number(name: &'static str, label: &'static str, help: &'static str, default: u32) -> Self {
        Self {
            name,
            label,
            value: FormFieldValue::Number(default),
            required: false,
            help_text: help,
            error: None,
            editing: false,
            cursor: 0,
        }
    }

    fn optional_number(name: &'static str, label: &'static str, help: &'static str) -> Self {
        Self {
            name,
            label,
            value: FormFieldValue::OptionalNumber(None),
            required: false,
            help_text: help,
            error: None,
            editing: false,
            cursor: 0,
        }
    }

    fn optional_port(name: &'static str, label: &'static str, help: &'static str) -> Self {
        Self {
            name,
            label,
            value: FormFieldValue::OptionalPort(None),
            required: false,
            help_text: help,
            error: None,
            editing: false,
            cursor: 0,
        }
    }

    fn optional_bool(name: &'static str, label: &'static str, help: &'static str) -> Self {
        Self {
            name,
            label,
            value: FormFieldValue::OptionalBoolean(None),
            required: false,
            help_text: help,
            error: None,
            editing: false,
            cursor: 0,
        }
    }

    fn auto_behavior(name: &'static str, label: &'static str, help: &'static str) -> Self {
        Self {
            name,
            label,
            value: FormFieldValue::AutoBehavior(vec![]),
            required: false,
            help_text: help,
            error: None,
            editing: false,
            cursor: 0,
        }
    }

    fn retrigger(name: &'static str, label: &'static str, help: &'static str) -> Self {
        Self {
            name,
            label,
            value: FormFieldValue::Retrigger(CronRetrigger::Finish),
            required: false,
            help_text: help,
            error: None,
            editing: false,
            cursor: 0,
        }
    }

    fn string_list(name: &'static str, label: &'static str, help: &'static str) -> Self {
        Self {
            name,
            label,
            value: FormFieldValue::StringList(vec![]),
            required: false,
            help_text: help,
            error: None,
            editing: false,
            cursor: 0,
        }
    }

    pub fn get_text(&self) -> String {
        match &self.value {
            FormFieldValue::Text(s) => s.clone(),
            FormFieldValue::OptionalText(Some(s)) => s.clone(),
            FormFieldValue::OptionalText(None) => String::new(),
            FormFieldValue::Number(n) => n.to_string(),
            FormFieldValue::OptionalNumber(Some(n)) => n.to_string(),
            FormFieldValue::OptionalNumber(None) => String::new(),
            FormFieldValue::OptionalPort(Some(p)) => p.to_string(),
            FormFieldValue::OptionalPort(None) => String::new(),
            FormFieldValue::StringList(v) => v.join(", "),
            _ => String::new(),
        }
    }

    pub fn set_text(&mut self, text: String) {
        // Any edit invalidates a previous validation error; arms below
        // re-set it for input that fails to parse.
        self.error = None;
        match &mut self.value {
            FormFieldValue::Text(s) => *s = text,
            FormFieldValue::OptionalText(opt) => {
                *opt = if text.is_empty() { None } else { Some(text) };
            }
            FormFieldValue::Number(n) => {
                let trimmed = text.trim();
                if trimmed.is_empty() {
                    *n = 0;
                    self.error = None;
                } else {
                    match trimmed.parse() {
                        Ok(value) => {
                            *n = value;
                            self.error = None;
                        }
                        Err(_) => {
                            *n = 0;
                            self.error = Some("Invalid number".to_string());
                        }
                    }
                }
            }
            FormFieldValue::OptionalNumber(opt) => {
                *opt = text.parse().ok();
            }
            FormFieldValue::OptionalPort(opt) => {
                let trimmed = text.trim();
                if trimmed.is_empty() {
                    *opt = None;
                    self.error = None;
                } else {
                    match trimmed.parse() {
                        Ok(value) => {
                            *opt = Some(value);
                            self.error = None;
                        }
                        Err(e) => {
                            *opt = None;
                            self.error = Some(e);
                        }
                    }
                }
            }
            FormFieldValue::StringList(v) => {
                *v = text
                    .split(',')
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect();
            }
            _ => {}
        }
    }

    pub fn is_text_editable(&self) -> bool {
        matches!(
            self.value,
            FormFieldValue::Text(_)
                | FormFieldValue::OptionalText(_)
                | FormFieldValue::Number(_)
                | FormFieldValue::OptionalNumber(_)
                | FormFieldValue::OptionalPort(_)
                | FormFieldValue::StringList(_)
        )
    }
}

/// An argv `run` as text for the single-line editor field, read back by
/// [`edit_text_to_argv`].
///
/// POSIX shell quoting, except on Windows: there a backslash separates path
/// components, so it is never an escape, and quoting uses single or double
/// quotes only.
fn argv_to_edit_text(argv: &[String]) -> String {
    if cfg!(windows) {
        argv.iter()
            .map(|arg| windows_edit_quote(arg))
            .collect::<Vec<_>>()
            .join(" ")
    } else {
        shell_words::join(argv)
    }
}

/// Why the editor's text cannot be saved as an argv command, if it cannot.
fn argv_edit_error(text: &str) -> Option<String> {
    match edit_text_to_argv(text).as_deref() {
        Ok([]) => Some("Required".to_string()),
        Ok([program, ..]) if program.is_empty() => Some("The program name is empty".to_string()),
        Ok([program, ..]) if program == "exec" => {
            Some("Remove exec: this command starts the program without a shell".to_string())
        }
        Ok(_) => None,
        Err(_) => Some("Unbalanced quotes".to_string()),
    }
}

/// Split the editor's text back into arguments; `Err` for an unclosed quote.
fn edit_text_to_argv(text: &str) -> Result<Vec<String>, String> {
    if cfg!(windows) {
        windows_edit_split(text)
    } else {
        shell_words::split(text).map_err(|e| e.to_string())
    }
}

/// Quote `arg` so [`windows_edit_split`] reads it back unchanged.
fn windows_edit_quote(arg: &str) -> String {
    if !arg.is_empty() && !arg.contains(|c: char| c.is_whitespace() || c == '\'' || c == '"') {
        return arg.to_string();
    }
    // Quoted runs join into one word, so a single quote can sit in a
    // double-quoted run next to single-quoted text: it's -> 'it'"'"'s'.
    let mut quoted = String::from("'");
    for c in arg.chars() {
        if c == '\'' {
            quoted.push_str("'\"'\"'");
        } else {
            quoted.push(c);
        }
    }
    quoted.push('\'');
    quoted
}

/// Split on whitespace, with `'...'` and `"..."` taken literally, and
/// backslashes kept as they are.
fn windows_edit_split(text: &str) -> Result<Vec<String>, String> {
    let mut words = Vec::new();
    let mut word = String::new();
    // Whether a word has begun: `''` is an empty argument, not nothing.
    let mut in_word = false;
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        match c {
            '\'' | '"' => {
                in_word = true;
                loop {
                    match chars.next() {
                        Some(q) if q == c => break,
                        Some(other) => word.push(other),
                        None => return Err("unclosed quote".to_string()),
                    }
                }
            }
            c if c.is_whitespace() => {
                if in_word {
                    words.push(std::mem::take(&mut word));
                    in_word = false;
                }
            }
            c => {
                in_word = true;
                word.push(c);
            }
        }
    }
    if in_word {
        words.push(word);
    }
    Ok(words)
}

/// State for the daemon config editor
#[derive(Debug, Clone)]
pub struct EditorState {
    pub mode: EditMode,
    pub daemon_id: String,
    pub daemon_id_editing: bool,
    pub daemon_id_cursor: usize,
    pub daemon_id_error: Option<String>,
    pub fields: Vec<FormField>,
    pub focused_field: usize,
    pub config_path: PathBuf,
    pub unsaved_changes: bool,
    #[allow(dead_code)]
    pub scroll_offset: usize,
    /// Preserved config field for ready_cmd (no form UI yet)
    preserved_ready_cmd: Option<ReadyCmd>,
    /// Preserved `oneshot` flag (no form UI yet). Without this, saving a
    /// oneshot daemon through the editor would silently turn it back into a
    /// long-running service.
    preserved_oneshot: Option<bool>,
    /// The argv form of `run`, which the single-line field cannot hold. Saving
    /// with the field unchanged keeps it; editing the text makes it a shell
    /// command line.
    preserved_run_argv: Option<RunCommand>,
    /// Preserved ready_http statuses (no form UI yet)
    preserved_ready_http_status: Option<Vec<u16>>,
    /// Preserved ready_http timeout (no form UI yet)
    preserved_ready_http_timeout: Option<std::time::Duration>,
    /// Preserved ready_output timeout (no form UI yet)
    preserved_ready_output_timeout: Option<std::time::Duration>,
    /// Preserved health_cmd parameters (only `run` has form UI)
    preserved_health_cmd: Option<HealthCmd>,
    /// Preserved health_http parameters (only `url` has form UI)
    preserved_health_http: Option<HealthHttp>,
    /// Preserved health_port parameters (only the port has form UI)
    preserved_health_port: Option<HealthPort>,
    preserved_depends_as: IndexMap<String, DaemonId>,
}

impl EditorState {
    pub fn new_create(config_path: PathBuf) -> Self {
        Self {
            mode: EditMode::Create,
            daemon_id: String::new(),
            daemon_id_editing: true,
            daemon_id_cursor: 0,
            daemon_id_error: None,
            fields: Self::default_fields(),
            focused_field: 0,
            config_path,
            unsaved_changes: false,
            scroll_offset: 0,
            preserved_ready_cmd: None,
            preserved_oneshot: None,
            preserved_run_argv: None,
            preserved_ready_http_status: None,
            preserved_ready_http_timeout: None,
            preserved_ready_output_timeout: None,
            preserved_health_cmd: None,
            preserved_health_http: None,
            preserved_health_port: None,
            preserved_depends_as: IndexMap::new(),
        }
    }

    pub fn new_edit(daemon_id: String, config: &PitchforkTomlDaemon, config_path: PathBuf) -> Self {
        Self {
            mode: EditMode::Edit {
                original_id: daemon_id.clone(),
            },
            daemon_id,
            daemon_id_editing: false,
            daemon_id_cursor: 0,
            daemon_id_error: None,
            fields: Self::fields_from_config(config),
            focused_field: 0,
            config_path,
            unsaved_changes: false,
            scroll_offset: 0,
            preserved_ready_cmd: config.ready_cmd.clone(),
            preserved_oneshot: config.oneshot,
            preserved_run_argv: config.run.is_argv().then(|| config.run.clone()),
            preserved_ready_http_status: config
                .ready_http
                .as_ref()
                .and_then(|h| (!h.status.is_empty()).then(|| h.status.clone())),
            preserved_ready_http_timeout: config.ready_http.as_ref().and_then(|h| h.timeout),
            preserved_ready_output_timeout: config.ready_output.as_ref().and_then(|o| o.timeout),
            preserved_health_cmd: config.health_cmd.clone(),
            preserved_health_http: config.health_http.clone(),
            preserved_health_port: config.health_port.clone(),
            preserved_depends_as: config.depends_as.clone(),
        }
    }

    fn default_fields() -> Vec<FormField> {
        vec![
            FormField::text(
                "run",
                "Run Command",
                "Command to execute. Prepend 'exec' to avoid shell overhead.",
                true,
            ),
            FormField::optional_text(
                "dir",
                "Working Directory",
                "Working directory for the daemon. Relative to pitchfork.toml location.",
            ),
            FormField::string_list(
                "env",
                "Environment Variables",
                "Comma-separated KEY=VALUE pairs (e.g., NODE_ENV=dev, PORT=3000).",
            ),
            FormField::auto_behavior(
                "auto",
                "Auto Behavior",
                "Auto start/stop based on directory hooks.",
            ),
            FormField::number(
                "retry",
                "Retry Count",
                "Number of retry attempts on failure (0 = no retries).",
                0,
            ),
            FormField::optional_number(
                "ready_delay",
                "Ready Delay (ms)",
                "Milliseconds to wait before considering daemon ready.",
            ),
            FormField::optional_text(
                "ready_output",
                "Ready Output Pattern",
                "Regex pattern in ANSI-stripped stdout/stderr indicating readiness.",
            ),
            FormField::optional_text(
                "ready_http",
                "Ready HTTP URL",
                "HTTP URL to poll for readiness (expects 2xx).",
            ),
            FormField::optional_port(
                "ready_port",
                "Ready Port",
                "TCP port to check for readiness (1-65535).",
            ),
            FormField::optional_text(
                "health_cmd",
                "Health Command",
                "Shell command that must exit 0 for the daemon to stay healthy.",
            ),
            FormField::optional_text(
                "health_http",
                "Health HTTP URL",
                "HTTP URL to poll for health (expects 2xx).",
            ),
            FormField::optional_port(
                "health_port",
                "Health Port",
                "TCP port that must accept connections for the daemon to stay healthy (1-65535).",
            ),
            FormField::optional_bool(
                "boot_start",
                "Start on Boot",
                "Automatically start this daemon on system boot.",
            ),
            FormField::string_list(
                "depends",
                "Dependencies",
                "Comma-separated daemon names that must start first.",
            ),
            FormField::string_list(
                "watch",
                "Watch Files",
                "Comma-separated glob patterns to watch for auto-restart.",
            ),
            FormField::optional_text(
                "cron_schedule",
                "Cron Schedule",
                "Cron expression (e.g., '*/5 * * * *' for every 5 minutes).",
            ),
            FormField::retrigger(
                "cron_retrigger",
                "Cron Retrigger",
                "Behavior when cron triggers while previous run is active.",
            ),
            FormField::optional_bool(
                "cron_immediate",
                "Cron Immediate",
                "Trigger immediately on first check (default: false).",
            ),
        ]
    }

    fn fields_from_config(config: &PitchforkTomlDaemon) -> Vec<FormField> {
        let mut fields = Self::default_fields();

        for field in &mut fields {
            match field.name {
                "run" => {
                    field.value = FormFieldValue::Text(match &config.run {
                        RunCommand::Argv(argv) => argv_to_edit_text(argv),
                        RunCommand::Shell(run) => run.clone(),
                    })
                }
                "dir" => field.value = FormFieldValue::OptionalText(config.dir.clone()),
                "env" => {
                    field.value = FormFieldValue::StringList(
                        config
                            .env
                            .as_ref()
                            .map(|m| m.iter().map(|(k, v)| format!("{k}={v}")).collect())
                            .unwrap_or_default(),
                    );
                }
                "auto" => field.value = FormFieldValue::AutoBehavior(config.auto.clone()),
                "retry" => field.value = FormFieldValue::Number(config.retry.count()),
                "ready_delay" => field.value = FormFieldValue::OptionalNumber(config.ready_delay),
                "ready_output" => {
                    field.value = FormFieldValue::OptionalText(
                        config.ready_output.as_ref().map(|o| o.pattern.clone()),
                    )
                }
                "ready_http" => {
                    field.value = FormFieldValue::OptionalText(
                        config.ready_http.as_ref().map(|h| h.url.clone()),
                    )
                }
                "ready_port" => {
                    field.value = FormFieldValue::OptionalPort(config.ready_port.clone())
                }
                "health_cmd" => {
                    field.value = FormFieldValue::OptionalText(config.health_cmd.as_ref().map(
                        |c| match &c.run {
                            RunCommand::Argv(argv) => argv_to_edit_text(argv),
                            RunCommand::Shell(run) => run.clone(),
                        },
                    ))
                }
                "health_http" => {
                    field.value = FormFieldValue::OptionalText(
                        config.health_http.as_ref().map(|h| h.url.clone()),
                    )
                }
                "health_port" => {
                    field.value =
                        FormFieldValue::OptionalPort(config.health_port.as_ref().map(|hp| {
                            ReadyPort {
                                port: hp.port,
                                template: hp.template.clone(),
                                timeout: None,
                            }
                        }))
                }
                "boot_start" => field.value = FormFieldValue::OptionalBoolean(config.boot_start),
                "depends" => {
                    field.value = FormFieldValue::StringList(
                        config
                            .depends
                            .iter()
                            .map(|d: &DaemonId| d.qualified())
                            .collect(),
                    )
                }
                "watch" => field.value = FormFieldValue::StringList(config.watch.clone()),
                "cron_schedule" => {
                    field.value = FormFieldValue::OptionalText(
                        config.cron.as_ref().map(|c| c.schedule.clone()),
                    );
                }
                "cron_retrigger" => {
                    field.value = FormFieldValue::Retrigger(
                        config
                            .cron
                            .as_ref()
                            .map(|c| c.retrigger)
                            .unwrap_or(CronRetrigger::Finish),
                    );
                }
                "cron_immediate" => {
                    field.value =
                        FormFieldValue::OptionalBoolean(config.cron.as_ref().map(|c| c.immediate));
                }
                _ => {}
            }
        }

        fields
    }

    pub fn to_daemon_config(&self) -> PitchforkTomlDaemon {
        let mut config = PitchforkTomlDaemon {
            ready_cmd: self.preserved_ready_cmd.clone(),
            oneshot: self.preserved_oneshot,
            path: Some(self.config_path.clone()),
            ..PitchforkTomlDaemon::default()
        };

        let mut cron_schedule: Option<String> = None;
        let mut cron_retrigger = CronRetrigger::Finish;
        let mut cron_immediate = false;

        for field in &self.fields {
            match (field.name, &field.value) {
                ("run", FormFieldValue::Text(s)) => {
                    config.run = match &self.preserved_run_argv {
                        Some(RunCommand::Argv(argv)) if argv_to_edit_text(argv) == *s => {
                            RunCommand::Argv(argv.clone())
                        }
                        // An edit is split back the way the field quoted it, and
                        // stays an array. `validate` has already refused text
                        // that cannot be.
                        Some(_) => match edit_text_to_argv(s) {
                            Ok(words) if !words.is_empty() => words.into(),
                            _ => s.clone().into(),
                        },
                        None => s.clone().into(),
                    };
                }
                ("dir", FormFieldValue::OptionalText(s)) => config.dir = s.clone(),
                ("env", FormFieldValue::StringList(v)) => {
                    if v.is_empty() {
                        config.env = None;
                    } else {
                        let mut map = indexmap::IndexMap::new();
                        for entry in v {
                            if let Some((k, val)) = entry.split_once('=') {
                                map.insert(k.trim().to_string(), val.trim().to_string());
                            }
                        }
                        config.env = if map.is_empty() { None } else { Some(map) };
                    }
                }
                ("auto", FormFieldValue::AutoBehavior(v)) => config.auto = v.clone(),
                ("retry", FormFieldValue::Number(n)) => config.retry = Retry(*n),
                ("ready_delay", FormFieldValue::OptionalNumber(n)) => config.ready_delay = *n,
                ("ready_output", FormFieldValue::OptionalText(s)) => {
                    config.ready_output = s.clone().map(|pattern| ReadyOutput {
                        pattern,
                        timeout: self.preserved_ready_output_timeout,
                    })
                }
                ("ready_http", FormFieldValue::OptionalText(s)) => {
                    config.ready_http = s.clone().map(|url| ReadyHttp {
                        url,
                        status: self.preserved_ready_http_status.clone().unwrap_or_default(),
                        timeout: self.preserved_ready_http_timeout,
                    })
                }
                ("ready_port", FormFieldValue::OptionalPort(p)) => config.ready_port = p.clone(),
                ("health_cmd", FormFieldValue::OptionalText(s)) => {
                    config.health_cmd = s.clone().map(|text| {
                        let mut cmd = self.preserved_health_cmd.clone().unwrap_or_default();
                        // An array stays an array, edited or not, as for `run`.
                        cmd.run = match &cmd.run {
                            RunCommand::Argv(argv) if argv_to_edit_text(argv) == text => {
                                RunCommand::Argv(argv.clone())
                            }
                            RunCommand::Argv(_) => match edit_text_to_argv(&text) {
                                Ok(words) if !words.is_empty() => words.into(),
                                _ => text.into(),
                            },
                            RunCommand::Shell(_) => text.into(),
                        };
                        cmd
                    })
                }
                ("health_http", FormFieldValue::OptionalText(s)) => {
                    config.health_http = s.clone().map(|url| {
                        let mut http = self.preserved_health_http.clone().unwrap_or_default();
                        http.url = url;
                        http
                    })
                }
                ("health_port", FormFieldValue::OptionalPort(p)) => {
                    config.health_port = p.clone().map(|port_value| {
                        let mut hp = self.preserved_health_port.clone().unwrap_or_default();
                        hp.port = port_value.port;
                        hp.template = port_value.template;
                        hp
                    })
                }
                ("boot_start", FormFieldValue::OptionalBoolean(b)) => config.boot_start = *b,
                ("depends", FormFieldValue::StringList(v)) => {
                    config.depends = v.iter().filter_map(|s| DaemonId::parse(s).ok()).collect();
                    // Keep the template names of dependencies still listed.
                    config.depends_as = self
                        .preserved_depends_as
                        .iter()
                        .filter(|(_, id)| config.depends.contains(id))
                        .map(|(alias, id)| (alias.clone(), id.clone()))
                        .collect();
                }
                ("watch", FormFieldValue::StringList(v)) => config.watch = v.clone(),
                ("cron_schedule", FormFieldValue::OptionalText(s)) => cron_schedule = s.clone(),
                ("cron_retrigger", FormFieldValue::Retrigger(r)) => cron_retrigger = *r,
                ("cron_immediate", FormFieldValue::OptionalBoolean(b)) => {
                    cron_immediate = b.unwrap_or(false);
                }
                _ => {}
            }
        }

        if let Some(schedule) = cron_schedule {
            config.cron = Some(PitchforkTomlCron {
                schedule,
                retrigger: cron_retrigger,
                immediate: cron_immediate,
            });
        }

        config
    }

    pub fn next_field(&mut self) {
        // Stop editing current field if text editing
        if let Some(field) = self.fields.get_mut(self.focused_field) {
            field.editing = false;
        }

        // When leaving daemon_id editing, don't increment - just move to first form field
        if self.daemon_id_editing {
            self.daemon_id_editing = false;
            return;
        }

        if self.focused_field < self.fields.len() - 1 {
            self.focused_field += 1;
        }
    }

    pub fn prev_field(&mut self) {
        // Stop editing current field if text editing
        if let Some(field) = self.fields.get_mut(self.focused_field) {
            field.editing = false;
        }
        self.daemon_id_editing = false;

        if self.focused_field > 0 {
            self.focused_field -= 1;
        }
    }

    pub fn toggle_current_field(&mut self) {
        if let Some(field) = self.fields.get_mut(self.focused_field) {
            let toggled = match &mut field.value {
                FormFieldValue::Boolean(b) => {
                    *b = !*b;
                    true
                }
                FormFieldValue::OptionalBoolean(opt) => {
                    *opt = match opt {
                        None => Some(true),
                        Some(true) => Some(false),
                        Some(false) => None,
                    };
                    true
                }
                FormFieldValue::AutoBehavior(v) => {
                    // Cycle through: [] -> [Start] -> [Stop] -> [Start, Stop] -> []
                    let has_start = v.contains(&PitchforkTomlAuto::Start);
                    let has_stop = v.contains(&PitchforkTomlAuto::Stop);
                    *v = match (has_start, has_stop) {
                        (false, false) => vec![PitchforkTomlAuto::Start],
                        (true, false) => vec![PitchforkTomlAuto::Stop],
                        (false, true) => vec![PitchforkTomlAuto::Start, PitchforkTomlAuto::Stop],
                        (true, true) => vec![],
                    };
                    true
                }
                FormFieldValue::Retrigger(r) => {
                    *r = match r {
                        CronRetrigger::Finish => CronRetrigger::Always,
                        CronRetrigger::Always => CronRetrigger::Success,
                        CronRetrigger::Success => CronRetrigger::Fail,
                        CronRetrigger::Fail => CronRetrigger::Finish,
                    };
                    true
                }
                _ => false,
            };
            if toggled {
                self.unsaved_changes = true;
            }
        }
    }

    pub fn start_editing(&mut self) {
        if let Some(field) = self.fields.get_mut(self.focused_field) {
            if field.is_text_editable() {
                field.editing = true;
                field.cursor = field.get_text().chars().count();
            } else {
                // For non-text fields, toggle them
                self.toggle_current_field();
            }
        }
    }

    pub fn stop_editing(&mut self) {
        if let Some(field) = self.fields.get_mut(self.focused_field) {
            field.editing = false;
        }
        self.daemon_id_editing = false;
    }

    pub fn is_editing(&self) -> bool {
        self.daemon_id_editing
            || self
                .fields
                .get(self.focused_field)
                .map(|f| f.editing)
                .unwrap_or(false)
    }

    pub fn text_push(&mut self, c: char) {
        if self.daemon_id_editing {
            let byte_idx = char_to_byte_index(&self.daemon_id, self.daemon_id_cursor);
            self.daemon_id.insert(byte_idx, c);
            self.daemon_id_cursor += 1;
            self.unsaved_changes = true;
        } else if let Some(field) = self.fields.get_mut(self.focused_field)
            && field.editing
        {
            let mut text = field.get_text();
            let byte_idx = char_to_byte_index(&text, field.cursor);
            text.insert(byte_idx, c);
            field.cursor += 1;
            field.set_text(text);
            self.unsaved_changes = true;
        }
    }

    pub fn text_pop(&mut self) {
        if self.daemon_id_editing && self.daemon_id_cursor > 0 {
            self.daemon_id_cursor -= 1;
            let byte_idx = char_to_byte_index(&self.daemon_id, self.daemon_id_cursor);
            self.daemon_id.remove(byte_idx);
            self.unsaved_changes = true;
        } else if let Some(field) = self.fields.get_mut(self.focused_field)
            && field.editing
            && field.cursor > 0
        {
            let mut text = field.get_text();
            // Value-backed fields (OptionalNumber/OptionalPort) drop invalid
            // input in set_text, so the cursor can be past the derived text.
            field.cursor = field.cursor.min(text.chars().count());
            if field.cursor == 0 {
                return;
            }
            field.cursor -= 1;
            let byte_idx = char_to_byte_index(&text, field.cursor);
            text.remove(byte_idx);
            field.set_text(text);
            // For Number fields, sync cursor to end if value defaulted to "0"
            // This handles the case where backspacing to empty makes value 0
            if matches!(field.value, FormFieldValue::Number(_)) {
                field.cursor = field.get_text().chars().count();
            }
            self.unsaved_changes = true;
        }
    }

    pub fn validate(&mut self) -> bool {
        let mut valid = true;

        // Validate daemon ID
        self.daemon_id_error = None;
        if self.daemon_id.is_empty() {
            self.daemon_id_error = Some("Name is required".to_string());
            valid = false;
        } else if !self
            .daemon_id
            .chars()
            .all(|c| c.is_alphanumeric() || c == '-' || c == '_')
        {
            self.daemon_id_error =
                Some("Only letters, digits, hyphens, and underscores allowed".to_string());
            valid = false;
        }

        // Validate fields
        let run_is_argv = self.preserved_run_argv.is_some();
        let health_cmd_is_argv = self
            .preserved_health_cmd
            .as_ref()
            .is_some_and(|c| c.run.is_argv());
        for field in &mut self.fields {
            // Keep parse errors from set_text (e.g. out-of-range ready_port):
            // the typed value was already dropped, so saving now would
            // silently lose the field.
            if field.error.is_some() {
                valid = false;
                continue;
            }

            match (field.name, &field.value) {
                ("run", FormFieldValue::Text(s)) if s.is_empty() => {
                    field.error = Some("Required".to_string());
                    valid = false;
                }
                ("run", FormFieldValue::Text(s)) if run_is_argv => {
                    if let Some(error) = argv_edit_error(s) {
                        field.error = Some(error);
                        valid = false;
                    }
                }
                ("health_cmd", FormFieldValue::OptionalText(Some(s))) if health_cmd_is_argv => {
                    if let Some(error) = argv_edit_error(s) {
                        field.error = Some(error);
                        valid = false;
                    }
                }
                ("ready_http", FormFieldValue::OptionalText(Some(url)))
                    if !(url.starts_with("http://") || url.starts_with("https://")) =>
                {
                    field.error = Some("Must start with http:// or https://".to_string());
                    valid = false;
                }
                ("health_http", FormFieldValue::OptionalText(Some(url)))
                    if !(url.starts_with("http://") || url.starts_with("https://")) =>
                {
                    field.error = Some("Must start with http:// or https://".to_string());
                    valid = false;
                }
                _ => {}
            }
        }

        valid
    }
}

/// State for config file selection
#[derive(Debug, Clone)]
pub struct ConfigFileSelector {
    pub files: Vec<PathBuf>,
    pub selected: usize,
}

#[derive(Debug, Clone)]
pub enum PendingAction {
    Stop(DaemonId),
    Restart(DaemonId),
    Disable(DaemonId),
    // Batch operations
    BatchStop(Vec<DaemonId>),
    BatchRestart(Vec<DaemonId>),
    BatchDisable(Vec<DaemonId>),
    Clean(Vec<DaemonId>),
    // Config editor actions
    DeleteDaemon { id: String, config_path: PathBuf },
    DiscardEditorChanges,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SortColumn {
    #[default]
    Name,
    Status,
    Cpu,
    Memory,
    Uptime,
}

impl SortColumn {
    pub fn next(self) -> Self {
        match self {
            Self::Name => Self::Status,
            Self::Status => Self::Cpu,
            Self::Cpu => Self::Memory,
            Self::Memory => Self::Uptime,
            Self::Uptime => Self::Name,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SortOrder {
    #[default]
    Ascending,
    Descending,
}

impl SortOrder {
    pub fn toggle(self) -> Self {
        match self {
            Self::Ascending => Self::Descending,
            Self::Descending => Self::Ascending,
        }
    }

    pub fn indicator(self) -> &'static str {
        match self {
            Self::Ascending => "↑",
            Self::Descending => "↓",
        }
    }
}

pub struct App {
    pub daemons: Vec<Daemon>,
    pub disabled: Vec<DaemonId>,
    pub selected: usize,
    pub view: View,
    pub prev_view: View,
    pub log_content: Vec<String>,
    pub log_daemon_id: Option<DaemonId>,
    pub log_scroll: usize,
    pub log_follow: bool, // Auto-scroll to bottom as new lines appear
    pub message: Option<String>,
    pub message_time: Option<Instant>,
    pub process_stats: HashMap<u32, ProcessStats>, // PID -> stats
    pub stats_history: HashMap<DaemonId, StatsHistory>, // daemon_id -> history
    pub pending_action: Option<PendingAction>,
    pub loading_text: Option<String>,
    pub search_query: String,
    pub search_active: bool,
    // Sorting
    pub sort_column: SortColumn,
    pub sort_order: SortOrder,
    // Log search
    pub log_search_query: String,
    pub log_search_active: bool,
    pub log_search_matches: Vec<usize>, // Line indices that match
    pub log_search_current: usize,      // Current match index
    // Details view daemon (now used for full-page details view from 'l' key)
    pub details_daemon_id: Option<DaemonId>,
    // Whether logs are expanded to fill the screen (hides charts)
    pub logs_expanded: bool,
    // Multi-select state
    pub multi_select: HashSet<DaemonId>,
    // Config-only daemons (defined in pitchfork.toml but not currently active)
    pub config_daemon_ids: HashSet<DaemonId>,
    // Whether to show config-only daemons in the list
    pub show_available: bool,
    // Config editor state
    pub editor_state: Option<EditorState>,
    // Config file selector state
    pub file_selector: Option<ConfigFileSelector>,
    // Resource reservations view
    pub resource_snapshot: Option<ResourceSnapshot>,
    pub resource_selected: usize,
    pub resource_error: Option<String>,
    pub resource_table_state: ratatui::widgets::TableState,
    // Network view state
    pub network_listeners: Vec<Listener>,
    pub network_search_query: String,
    pub network_search_active: bool,
    pub network_selected: usize,
    pub network_scroll_offset: usize,
    pub network_selected_pid: Option<u32>, // Store PID to ensure correct targeting
    pub network_visible_rows: usize,       // Cached visible row count for scroll calculations
    // Namespace scope from `--namespace`/`--project`; applied when fetching
    // the daemon list, so search/sort/selection all operate on the scoped set
    pub namespace_filter: NamespaceFilter,
    // Compact layout for short panes (`--compact` / `tui.compact`)
    pub compact: bool,
    // Where the dashboard last drew its daemon rows, and the index of the
    // first one, so mouse clicks can be mapped back to a daemon
    pub table_rows_area: Rect,
    pub table_offset: usize,
    pub help_scroll: u16,
}

impl App {
    pub fn new(namespace_filter: NamespaceFilter) -> Self {
        Self {
            namespace_filter,
            compact: false,
            table_rows_area: Rect::default(),
            table_offset: 0,
            help_scroll: 0,
            daemons: Vec::new(),
            disabled: Vec::new(),
            selected: 0,
            view: View::Dashboard,
            prev_view: View::Dashboard,
            log_content: Vec::new(),
            log_daemon_id: None,
            log_scroll: 1,
            log_follow: true,
            message: None,
            message_time: None,
            process_stats: HashMap::new(),
            stats_history: HashMap::new(),
            pending_action: None,
            loading_text: None,
            search_query: String::new(),
            search_active: false,
            sort_column: SortColumn::default(),
            sort_order: SortOrder::default(),
            log_search_query: String::new(),
            log_search_active: false,
            log_search_matches: Vec::new(),
            log_search_current: 0,
            details_daemon_id: None,
            logs_expanded: false,
            multi_select: HashSet::new(),
            config_daemon_ids: HashSet::new(),
            show_available: true, // Show available daemons by default
            editor_state: None,
            file_selector: None,
            resource_snapshot: None,
            resource_selected: 0,
            resource_error: None,
            resource_table_state: ratatui::widgets::TableState::default(),
            network_listeners: Vec::new(),
            network_search_query: String::new(),
            network_search_active: false,
            network_selected: 0,
            network_scroll_offset: 0,
            network_selected_pid: None,
            network_visible_rows: 20, // Default value, updated during draw
        }
    }

    pub fn confirm_action(&mut self, action: PendingAction) {
        self.pending_action = Some(action);
        self.prev_view = self.view;
        self.view = View::Confirm;
    }

    pub fn cancel_confirm(&mut self) {
        self.pending_action = None;
        self.view = self.prev_view;
    }

    pub fn take_pending_action(&mut self) -> Option<PendingAction> {
        self.view = self.prev_view;
        self.pending_action.take()
    }

    pub fn start_loading(&mut self, text: impl Into<String>) {
        self.loading_text = Some(text.into());
    }

    pub fn stop_loading(&mut self) {
        self.loading_text = None;
    }

    // Search functionality
    pub fn start_search(&mut self) {
        self.search_active = true;
    }

    pub fn end_search(&mut self) {
        self.search_active = false;
    }

    pub fn clear_search(&mut self) {
        self.search_query.clear();
        self.search_active = false;
        self.selected = 0;
    }

    pub fn search_push(&mut self, c: char) {
        self.search_query.push(c);
        // Reset selection when search changes
        self.selected = 0;
    }

    pub fn search_pop(&mut self) {
        self.search_query.pop();
        self.selected = 0;
    }

    pub fn filtered_daemons(&self) -> Vec<&Daemon> {
        let mut filtered: Vec<&Daemon> = if self.search_query.is_empty() {
            self.daemons.iter().collect()
        } else {
            // Use fuzzy matching with SkimMatcherV2
            let matcher = SkimMatcherV2::default();
            let mut scored: Vec<_> = self
                .daemons
                .iter()
                .filter_map(|d| {
                    matcher
                        .fuzzy_match(&d.id.qualified(), &self.search_query)
                        .map(|score| (d, score))
                })
                .collect();
            // Sort by score descending (best matches first)
            scored.sort_by_key(|s| std::cmp::Reverse(s.1));
            scored.into_iter().map(|(d, _)| d).collect()
        };

        // Sort the filtered list
        filtered.sort_by(|a, b| {
            let cmp = match self.sort_column {
                SortColumn::Name => {
                    a.id.to_string()
                        .to_lowercase()
                        .cmp(&b.id.to_string().to_lowercase())
                }
                SortColumn::Status => {
                    let status_order = |d: &Daemon| match &d.status {
                        crate::daemon_status::DaemonStatus::Running => 0,
                        crate::daemon_status::DaemonStatus::Waiting => 1,
                        crate::daemon_status::DaemonStatus::Stopping
                        | crate::daemon_status::DaemonStatus::Restarting => 2,
                        crate::daemon_status::DaemonStatus::Completed => 3,
                        crate::daemon_status::DaemonStatus::Stopped => 4,
                        crate::daemon_status::DaemonStatus::Errored(_) => 5,
                        crate::daemon_status::DaemonStatus::Failed(_) => 6,
                    };
                    status_order(a).cmp(&status_order(b))
                }
                SortColumn::Cpu => {
                    let cpu_a = a
                        .pid
                        .and_then(|p| self.get_stats(p))
                        .map(|s| s.cpu_percent)
                        .unwrap_or(0.0);
                    let cpu_b = b
                        .pid
                        .and_then(|p| self.get_stats(p))
                        .map(|s| s.cpu_percent)
                        .unwrap_or(0.0);
                    cpu_a
                        .partial_cmp(&cpu_b)
                        .unwrap_or(std::cmp::Ordering::Equal)
                }
                SortColumn::Memory => {
                    let mem_a = a
                        .pid
                        .and_then(|p| self.get_stats(p))
                        .map(|s| s.memory_bytes)
                        .unwrap_or(0);
                    let mem_b = b
                        .pid
                        .and_then(|p| self.get_stats(p))
                        .map(|s| s.memory_bytes)
                        .unwrap_or(0);
                    mem_a.cmp(&mem_b)
                }
                SortColumn::Uptime => {
                    let up_a = a
                        .pid
                        .and_then(|p| self.get_stats(p))
                        .map(|s| s.uptime_secs)
                        .unwrap_or(0);
                    let up_b = b
                        .pid
                        .and_then(|p| self.get_stats(p))
                        .map(|s| s.uptime_secs)
                        .unwrap_or(0);
                    up_a.cmp(&up_b)
                }
            };
            match self.sort_order {
                SortOrder::Ascending => cmp,
                SortOrder::Descending => cmp.reverse(),
            }
        });

        filtered
    }

    // Sorting
    pub fn cycle_sort(&mut self) {
        // If clicking the same column, toggle order; otherwise switch column
        self.sort_column = self.sort_column.next();
        self.selected = 0;
    }

    pub fn toggle_sort_order(&mut self) {
        self.sort_order = self.sort_order.toggle();
        self.selected = 0;
    }

    pub fn selected_daemon(&self) -> Option<&Daemon> {
        let filtered = self.filtered_daemons();
        filtered.get(self.selected).copied()
    }

    pub fn select_next(&mut self) {
        let count = self.filtered_daemons().len();
        if count > 0 {
            self.selected = (self.selected + 1) % count;
        }
    }

    pub fn select_prev(&mut self) {
        let count = self.filtered_daemons().len();
        if count > 0 {
            self.selected = self.selected.checked_sub(1).unwrap_or(count - 1);
        }
    }

    // Log follow mode
    pub fn toggle_log_follow(&mut self) {
        self.log_follow = !self.log_follow;
        if self.log_follow && !self.log_content.is_empty() {
            // Jump to bottom when enabling follow
            self.log_scroll = self.log_content.len();
        }
    }

    // Toggle logs expanded (hide/show charts)
    pub fn toggle_logs_expanded(&mut self) {
        self.logs_expanded = !self.logs_expanded;
    }

    // Multi-select methods
    pub fn toggle_select(&mut self) {
        if let Some(daemon) = self.selected_daemon() {
            let id = daemon.id.clone();
            if self.multi_select.contains(&id) {
                self.multi_select.remove(&id);
            } else {
                self.multi_select.insert(id);
            }
        }
    }

    pub fn select_all_visible(&mut self) {
        // Collect IDs first to avoid borrow conflict
        let ids: Vec<DaemonId> = self
            .filtered_daemons()
            .iter()
            .map(|d| d.id.clone())
            .collect();
        for id in ids {
            self.multi_select.insert(id);
        }
    }

    pub fn clear_selection(&mut self) {
        self.multi_select.clear();
    }

    pub fn is_selected(&self, daemon_id: &DaemonId) -> bool {
        self.multi_select.contains(daemon_id)
    }

    pub fn has_selection(&self) -> bool {
        !self.multi_select.is_empty()
    }

    pub fn selected_daemon_ids(&self) -> Vec<DaemonId> {
        self.multi_select.iter().cloned().collect()
    }

    pub fn set_message(&mut self, msg: impl Into<String>) {
        self.message = Some(msg.into());
        self.message_time = Some(Instant::now());
    }

    pub fn clear_stale_message(&mut self) {
        let duration = settings().tui_message_duration();
        if let Some(time) = self.message_time
            && time.elapsed() >= duration
        {
            self.message = None;
            self.message_time = None;
        }
    }

    pub fn get_stats(&self, pid: u32) -> Option<&ProcessStats> {
        self.process_stats.get(&pid)
    }

    fn refresh_process_stats(&mut self) {
        let pids: Vec<u32> = self.daemons.iter().filter_map(|d| d.pid).collect();
        if !pids.is_empty() {
            PROCS.refresh_if_stale();
        }
        self.process_stats.clear();

        let stats_by_pid = PROCS.get_batch_tree_stats_map(&pids);

        for daemon in &self.daemons {
            if let Some(pid) = daemon.pid
                && let Some(stats) = stats_by_pid.get(&pid).copied()
            {
                self.process_stats.insert(pid, stats);
                // Record history for this daemon
                let history = self.stats_history.entry(daemon.id.clone()).or_default();
                history.push(StatsSnapshot::from(&stats));
            }
        }
    }

    /// Get stats history for a daemon
    pub fn get_stats_history(&self, daemon_id: &DaemonId) -> Option<&StatsHistory> {
        self.stats_history.get(daemon_id)
    }

    /// Fetch fresh daemon data from IPC. Called from a background task.
    pub async fn fetch_daemon_data(
        client: &Arc<IpcClient>,
        namespace_filter: &NamespaceFilter,
    ) -> Result<Vec<DaemonListEntry>> {
        use crate::daemon_list::get_all_daemons;
        get_all_daemons(client, namespace_filter).await
    }

    /// Apply previously fetched daemon data to update app state.
    pub fn apply_refresh(&mut self, all_entries: Vec<DaemonListEntry>) {
        // Clear current lists
        self.daemons.clear();
        self.disabled.clear();
        self.config_daemon_ids.clear();

        for entry in all_entries {
            let daemon_id = entry.daemon.id.clone();

            if entry.is_disabled {
                self.disabled.push(daemon_id.clone());
            }

            if entry.is_available {
                self.config_daemon_ids.insert(daemon_id.clone());
            }

            if !entry.is_available || self.show_available {
                self.daemons.push(entry.daemon);
            }
        }

        self.refresh_process_stats();
        self.clear_stale_message();

        let total_count = self.total_daemon_count();
        if total_count > 0 && self.selected >= total_count {
            self.selected = total_count - 1;
        }

        if self.view == View::Logs
            && let Some(id) = self.log_daemon_id.clone()
        {
            self.load_logs(&id);
        }
    }

    pub async fn refresh(&mut self, client: &Arc<IpcClient>) -> Result<()> {
        let entries = Self::fetch_daemon_data(client, &self.namespace_filter).await?;
        self.apply_refresh(entries);
        Ok(())
    }

    /// Apply network listener data fetched by a background task.
    pub fn apply_resource_refresh(&mut self, result: crate::Result<ResourceSnapshot>) {
        match result {
            Ok(snapshot) => {
                let count = snapshot.granted.len() + snapshot.queued.len();
                if count == 0 {
                    self.resource_selected = 0;
                } else if self.resource_selected >= count {
                    self.resource_selected = count - 1;
                }
                self.resource_snapshot = Some(snapshot);
                self.resource_error = None;
            }
            Err(e) => {
                self.resource_error = Some(e.to_string());
            }
        }
    }

    pub fn resource_row_count(&self) -> usize {
        self.resource_snapshot
            .as_ref()
            .map(|s| s.granted.len() + s.queued.len())
            .unwrap_or(0)
    }

    pub fn apply_network_refresh(&mut self, listeners: Vec<Listener>) {
        self.network_listeners = listeners;

        let filtered_count = self.filtered_network_listeners().len();

        if filtered_count > 0 && self.network_selected >= filtered_count {
            self.network_selected = filtered_count - 1;
        } else if filtered_count == 0 {
            self.network_selected = 0;
        }

        let selected_pid = self
            .filtered_network_listeners()
            .get(self.network_selected)
            .map(|l| l.process.pid);
        self.network_selected_pid = selected_pid;
    }

    /// Get filtered network listeners based on search query
    pub fn filtered_network_listeners(&self) -> Vec<&listeners::Listener> {
        if self.network_search_query.is_empty() {
            return self.network_listeners.iter().collect();
        }

        let matcher = SkimMatcherV2::default();
        let query = &self.network_search_query;

        self.network_listeners
            .iter()
            .filter(|listener| {
                // Search by process name, PID, or port
                let search_text = format!(
                    "{} {} {}",
                    listener.process.name,
                    listener.process.pid,
                    listener.socket.port()
                );
                matcher.fuzzy_match(&search_text, query).is_some()
            })
            .collect()
    }

    /// Toggle network search active state
    pub fn toggle_network_search(&mut self) {
        self.network_search_active = !self.network_search_active;
        if !self.network_search_active {
            self.network_search_query.clear();
        }
        // Reset scroll and selection when toggling search
        self.network_selected = 0;
        self.network_scroll_offset = 0;
        // Update PID for new selection
        let filtered = self.filtered_network_listeners();
        self.network_selected_pid = filtered.first().map(|l| l.process.pid);
    }

    /// Clear network search
    pub fn clear_network_search(&mut self) {
        self.network_search_query.clear();
        self.network_search_active = false;
        // Reset scroll and selection
        self.network_selected = 0;
        self.network_scroll_offset = 0;
        // Update PID for new selection
        let filtered = self.filtered_network_listeners();
        self.network_selected_pid = filtered.first().map(|l| l.process.pid);
    }

    /// Check if a daemon is from config only (not currently active)
    pub fn is_config_only(&self, daemon_id: &DaemonId) -> bool {
        self.config_daemon_ids.contains(daemon_id)
    }

    /// Toggle showing available daemons from config
    pub fn toggle_show_available(&mut self) {
        self.show_available = !self.show_available;
    }

    /// Get total daemon count (for selection bounds)
    fn total_daemon_count(&self) -> usize {
        self.filtered_daemons().len()
    }

    pub fn scroll_logs_down(&mut self) {
        let max_scroll = self.log_content.len();
        self.log_scroll = (self.log_scroll + 1).clamp(1, max_scroll);
    }

    pub fn scroll_logs_up(&mut self) {
        self.log_scroll = self.log_scroll.saturating_sub(1).max(1);
    }

    /// Scroll down by half page (Ctrl+D)
    pub fn scroll_logs_page_down(&mut self, visible_lines: usize) {
        let half_page = visible_lines / 2;
        let max_scroll = self.log_content.len();
        self.log_scroll = (self.log_scroll + half_page).clamp(1, max_scroll);
    }

    /// Scroll up by half page (Ctrl+U)
    pub fn scroll_logs_page_up(&mut self, visible_lines: usize) {
        let half_page = visible_lines / 2;
        self.log_scroll = self.log_scroll.saturating_sub(half_page).max(1);
    }

    // Log search
    pub fn start_log_search(&mut self) {
        self.log_search_active = true;
        self.log_search_query.clear();
        self.log_search_matches.clear();
        self.log_search_current = 0;
    }

    pub fn end_log_search(&mut self) {
        self.log_search_active = false;
    }

    pub fn clear_log_search(&mut self) {
        self.log_search_query.clear();
        self.log_search_active = false;
        self.log_search_matches.clear();
        self.log_search_current = 0;
    }

    pub fn log_search_push(&mut self, c: char) {
        self.log_search_query.push(c);
        self.update_log_search_matches();
    }

    pub fn log_search_pop(&mut self) {
        self.log_search_query.pop();
        self.update_log_search_matches();
    }

    fn update_log_search_matches(&mut self) {
        self.log_search_matches.clear();
        if !self.log_search_query.is_empty() {
            let query = self.log_search_query.to_lowercase();
            for (i, line) in self.log_content.iter().enumerate() {
                if line.to_lowercase().contains(&query) {
                    self.log_search_matches.push(i);
                }
            }
            // Jump to first match if any
            if !self.log_search_matches.is_empty() {
                self.log_search_current = 0;
                self.jump_to_log_match();
            }
        }
    }

    pub fn log_search_next(&mut self) {
        if !self.log_search_matches.is_empty() {
            self.log_search_current = (self.log_search_current + 1) % self.log_search_matches.len();
            self.jump_to_log_match();
        }
    }

    pub fn log_search_prev(&mut self) {
        if !self.log_search_matches.is_empty() {
            self.log_search_current = self
                .log_search_current
                .checked_sub(1)
                .unwrap_or(self.log_search_matches.len() - 1);
            self.jump_to_log_match();
        }
    }

    fn jump_to_log_match(&mut self) {
        if let Some(&line_idx) = self.log_search_matches.get(self.log_search_current) {
            // Scroll so the match is visible (center it if possible)
            let half_page = 10; // Assume ~20 visible lines
            self.log_scroll = line_idx.saturating_sub(half_page).max(1);
            self.log_follow = false;
        }
    }

    // Details view
    pub fn show_details(&mut self, daemon_id: &DaemonId) {
        self.details_daemon_id = Some(daemon_id.clone());
        self.prev_view = self.view;
        self.view = View::Details;
    }

    pub fn hide_details(&mut self) {
        self.details_daemon_id = None;
        self.view = View::Dashboard;
    }

    /// View daemon details (charts + logs)
    pub fn view_daemon_details(&mut self, daemon_id: &DaemonId) {
        self.log_daemon_id = Some(daemon_id.clone());
        self.logs_expanded = false; // Start with charts visible
        self.load_logs(daemon_id);
        self.view = View::Logs; // Logs view is now the full daemon details view
    }

    fn load_logs(&mut self, daemon_id: &DaemonId) {
        const TUI_LOG_LIMIT: usize = 5000;
        let prev_len = self.log_content.len();

        self.log_content = match LOG_STORE.query(&crate::log_store::LogQuery {
            daemon_ids: vec![daemon_id.qualified()],
            from: None,
            to: None,
            limit: Some(TUI_LOG_LIMIT),
            order_desc: true,
            after_id: None,
            before_id: None,
            message_filters: Vec::new(),
            field_filters: Vec::new(),
            include_structured: false,
        }) {
            Ok(entries) if !entries.is_empty() => {
                let mut lines: Vec<String> = entries
                    .into_iter()
                    .map(|e| {
                        let ts = e.timestamp.format("%H:%M:%S").to_string();
                        format!("{} {}", ts, e.message)
                    })
                    .collect();
                lines.reverse();
                lines
            }
            _ => vec!["No logs available".to_string()],
        };

        // Auto-scroll to bottom when in follow mode
        if self.log_follow {
            self.log_scroll = self.log_content.len().max(1);
        } else if prev_len == 0 {
            // First load - start at bottom
            self.log_scroll = self.log_content.len().max(1);
        }
        // If not following and not first load, keep scroll position
    }

    pub fn show_help(&mut self) {
        self.view = View::Help;
        self.help_scroll = 0;
    }

    pub fn back_to_dashboard(&mut self) {
        self.view = View::Dashboard;
        self.log_daemon_id = None;
        self.log_content.clear();
        self.log_scroll = 1;
    }

    /// Returns (total, running, stopped, errored, available)
    pub fn stats(&self) -> (usize, usize, usize, usize, usize) {
        let available = self.config_daemon_ids.len();
        let total = self.daemons.len();
        let running = self
            .daemons
            .iter()
            .filter(|d| d.status.is_running())
            .count();
        // Don't count config-only daemons as stopped
        let stopped = self
            .daemons
            .iter()
            .filter(|d| d.status.is_stopped() && !self.config_daemon_ids.contains(&d.id))
            .count();
        let errored = self
            .daemons
            .iter()
            .filter(|d| d.status.is_errored() || d.status.is_failed())
            .count();
        (total, running, stopped, errored, available)
    }

    pub fn is_disabled(&self, daemon_id: &DaemonId) -> bool {
        self.disabled.contains(daemon_id)
    }

    // Config editor methods

    /// Get list of available config file paths
    pub fn get_config_files(&self) -> Vec<PathBuf> {
        let mut files: Vec<PathBuf> = PitchforkToml::list_paths()
            .into_iter()
            .filter(|p| p.exists())
            .collect();

        // Add option to create in current directory if not present
        let cwd_config = crate::env::CWD.join("pitchfork.toml");
        if !files.contains(&cwd_config) {
            files.push(cwd_config);
        }

        files
    }

    /// Open file selector for creating a new daemon
    pub fn open_file_selector(&mut self) {
        let files = self.get_config_files();
        self.file_selector = Some(ConfigFileSelector { files, selected: 0 });
        self.view = View::ConfigFileSelect;
    }

    /// Open editor for a new daemon with the selected config file
    pub fn open_editor_create(&mut self, config_path: PathBuf) {
        self.editor_state = Some(EditorState::new_create(config_path));
        self.file_selector = None;
        self.view = View::ConfigEditor;
    }

    /// Open editor for an existing daemon
    pub fn open_editor_edit(&mut self, daemon_id: &DaemonId) {
        let config = match PitchforkToml::all_merged() {
            Ok(config) => config,
            Err(e) => {
                self.set_message(format!("Failed to load config: {e}"));
                return;
            }
        };
        if let Some(daemon_config) = config.daemons.get(daemon_id) {
            let config_path = daemon_config
                .path
                .clone()
                .unwrap_or_else(|| crate::env::CWD.join("pitchfork.toml"));
            self.editor_state = Some(EditorState::new_edit(
                daemon_id.to_string(),
                daemon_config,
                config_path,
            ));
            self.view = View::ConfigEditor;
        } else {
            self.set_message(format!("Daemon '{daemon_id}' not found in config"));
        }
    }

    /// Close the editor and return to dashboard
    pub fn close_editor(&mut self) {
        self.editor_state = None;
        self.file_selector = None;
        self.view = View::Dashboard;
    }

    /// Save the current editor state to config file.
    /// Returns Ok(true) if saved successfully, Ok(false) if validation/duplicate error (don't close editor).
    pub fn save_editor_config(&mut self) -> Result<bool> {
        let editor = self
            .editor_state
            .as_mut()
            .ok_or_else(|| miette::miette!("No editor state"))?;

        // Validate
        if !editor.validate() {
            self.set_message("Please fix validation errors before saving");
            return Ok(false);
        }

        // Build daemon config
        let daemon_config = editor.to_daemon_config();

        // Parse daemon ID from string
        let daemon_id = DaemonId::parse(&editor.daemon_id)
            .map_err(|e| miette::miette!("Invalid daemon ID: {}", e))?;

        // Read existing config (or create new)
        let mut config = PitchforkToml::read(&editor.config_path)?;

        // Check for duplicate daemon ID
        let is_duplicate = match &editor.mode {
            EditMode::Create => config.daemons.contains_key(&daemon_id),
            EditMode::Edit { original_id } => {
                // Only a duplicate if ID changed AND new ID already exists
                let original_daemon_id = DaemonId::parse(original_id)
                    .map_err(|e| miette::miette!("Invalid original daemon ID: {}", e))?;
                original_daemon_id != daemon_id && config.daemons.contains_key(&daemon_id)
            }
        };

        if is_duplicate {
            self.set_message(format!("A daemon named '{daemon_id}' already exists"));
            return Ok(false);
        }

        // Handle rename case
        if let EditMode::Edit { original_id } = &editor.mode {
            let original_daemon_id = DaemonId::parse(original_id)
                .map_err(|e| miette::miette!("Invalid original daemon ID: {}", e))?;
            if original_daemon_id != daemon_id {
                config.daemons.shift_remove(&original_daemon_id);
            }
        }

        // Insert/update daemon
        config.daemons.insert(daemon_id, daemon_config);

        // A rename can make a dependency's `as` name clash with a daemon.
        if let Err(e) = config.validate_dependency_aliases() {
            self.set_message(format!("{e}"));
            return Ok(false);
        }

        // An `as` name can also clash with a daemon in a sibling file, or with
        // one a rename un-overrides. Check the merged config as it will load
        // after the save, before writing. A project that already fails to load
        // can still be saved, so it can be repaired.
        if let Err(e) = PitchforkToml::validate_aliases_after_save(&crate::env::CWD, &config) {
            self.set_message(format!("Not saved: {e}"));
            return Ok(false);
        }

        config.write()?;

        editor.unsaved_changes = false;
        let daemon_id = editor.daemon_id.clone();
        self.set_message(format!("Saved daemon '{daemon_id}'"));

        Ok(true)
    }

    /// Delete a daemon from the config file. Returns Ok(true) if deleted, Ok(false) if not found.
    pub fn delete_daemon_from_config(
        &mut self,
        id: &str,
        config_path: &std::path::Path,
    ) -> Result<bool> {
        let mut config = PitchforkToml::read(config_path)?;

        // For qualified IDs, parse directly; for bare names derive the namespace
        // from the config file path so project-level daemons are found correctly.
        let daemon_id = if id.contains('/') {
            DaemonId::parse(id)?
        } else {
            let ns = namespace_from_path(config_path)?;
            DaemonId::try_new(&ns, id)?
        };

        if config.daemons.shift_remove(&daemon_id).is_some() {
            config.write()?;
            Ok(true)
        } else {
            Ok(false)
        }
    }
}

impl Default for App {
    fn default() -> Self {
        Self::new(NamespaceFilter::default())
    }
}

#[cfg(test)]
mod run_argv_editor_tests {
    use super::*;

    fn argv(words: &[&str]) -> RunCommand {
        RunCommand::Argv(words.iter().map(|w| w.to_string()).collect())
    }

    fn editor(run: RunCommand) -> EditorState {
        let config = PitchforkTomlDaemon {
            run,
            ..PitchforkTomlDaemon::default()
        };
        EditorState::new_edit("api".to_string(), &config, PathBuf::from("pitchfork.toml"))
    }

    fn set_run(editor: &mut EditorState, text: &str) {
        let field = editor.fields.iter_mut().find(|f| f.name == "run").unwrap();
        field.set_text(text.to_string());
    }

    #[test]
    fn saving_keeps_dependency_template_names() {
        let dep = DaemonId::new("search-abc", "app");
        let mut config = PitchforkTomlDaemon {
            run: "echo".into(),
            depends: vec![dep.clone()],
            ..PitchforkTomlDaemon::default()
        };
        config.depends_as.insert("search".to_string(), dep.clone());
        let editor =
            EditorState::new_edit("api".to_string(), &config, PathBuf::from("pitchfork.toml"));
        let saved = editor.to_daemon_config();
        assert_eq!(saved.depends, vec![dep.clone()]);
        assert_eq!(saved.depends_as["search"], dep);
    }

    #[test]
    fn an_untouched_array_is_saved_as_an_array() {
        let run = argv(&["node", "my server.js"]);
        let editor = editor(run.clone());
        assert_eq!(editor.to_daemon_config().run, run);
    }

    #[test]
    fn an_edited_array_stays_an_array() {
        let mut editor = editor(argv(&["node", "my server.js"]));
        set_run(&mut editor, "node 'my server.js' --port 8080");
        assert!(editor.validate());
        assert_eq!(
            editor.to_daemon_config().run,
            argv(&["node", "my server.js", "--port", "8080"])
        );
    }

    #[test]
    fn an_edited_array_must_still_parse() {
        let mut editor = editor(argv(&["node", "server.js"]));
        set_run(&mut editor, "node 'server.js");
        assert!(!editor.validate());
        set_run(&mut editor, "exec node server.js");
        assert!(!editor.validate());
    }

    #[test]
    fn a_string_stays_a_string() {
        let mut editor = editor("exec node server.js".into());
        set_run(&mut editor, "exec node 'my server.js'");
        assert!(editor.validate());
        assert_eq!(editor.to_daemon_config().run, "exec node 'my server.js'");
    }
}

#[cfg(test)]
mod run_argv_editor_review_tests {
    use super::*;

    fn editor(run: RunCommand) -> EditorState {
        let config = PitchforkTomlDaemon {
            run,
            ..PitchforkTomlDaemon::default()
        };
        EditorState::new_edit("api".to_string(), &config, PathBuf::from("pitchfork.toml"))
    }

    fn set_run(editor: &mut EditorState, text: &str) {
        let field = editor.fields.iter_mut().find(|f| f.name == "run").unwrap();
        field.set_text(text.to_string());
    }

    #[test]
    fn windows_edit_text_round_trips_awkward_arguments() {
        let argv: Vec<String> = [
            r"C:\Program Files\node.exe",
            "",
            "it's",
            "say \"hi\"",
            "both ' and \"",
            r"trailing\",
            "a&b",
        ]
        .map(str::to_string)
        .to_vec();
        let text = argv
            .iter()
            .map(|a| windows_edit_quote(a))
            .collect::<Vec<_>>()
            .join(" ");
        assert_eq!(windows_edit_split(&text).unwrap(), argv, "text: {text}");
    }

    #[test]
    fn windows_edit_split_keeps_backslashes_and_refuses_open_quotes() {
        assert_eq!(
            windows_edit_split(r#"C:\Tools\node.exe "my server.js"  x"#).unwrap(),
            vec![r"C:\Tools\node.exe", "my server.js", "x"]
        );
        assert!(windows_edit_split("node 'server.js").is_err());
    }

    #[test]
    fn an_empty_program_is_rejected() {
        let mut editor = editor(RunCommand::Argv(vec!["node".into()]));
        set_run(&mut editor, "'' node");
        assert!(!editor.validate());
    }

    #[cfg(windows)]
    #[test]
    fn a_windows_path_keeps_its_backslashes() {
        let mut editor = editor(RunCommand::Argv(vec!["node".into()]));
        set_run(&mut editor, r"C:\Tools\node.exe --port 8080");
        assert!(editor.validate());
        assert_eq!(
            editor.to_daemon_config().run,
            RunCommand::Argv(vec![
                r"C:\Tools\node.exe".into(),
                "--port".into(),
                "8080".into()
            ])
        );
    }
}

#[cfg(test)]
mod health_cmd_argv_editor_tests {
    use super::*;
    use crate::config_types::HealthCmd;

    fn argv(words: &[&str]) -> RunCommand {
        RunCommand::Argv(words.iter().map(|w| w.to_string()).collect())
    }

    fn editor(health_cmd: HealthCmd) -> EditorState {
        let config = PitchforkTomlDaemon {
            run: "sleep 60".into(),
            health_cmd: Some(health_cmd),
            ..PitchforkTomlDaemon::default()
        };
        EditorState::new_edit("api".to_string(), &config, PathBuf::from("pitchfork.toml"))
    }

    fn set_health_cmd(editor: &mut EditorState, text: &str) {
        let field = editor
            .fields
            .iter_mut()
            .find(|f| f.name == "health_cmd")
            .unwrap();
        field.set_text(text.to_string());
    }

    #[test]
    fn an_untouched_array_is_saved_as_an_array_with_its_settings() {
        let health_cmd = HealthCmd {
            run: argv(&["pg_isready", "-h", "my host"]),
            interval: Some(std::time::Duration::from_secs(5)),
            ..HealthCmd::default()
        };
        let editor = editor(health_cmd.clone());
        assert_eq!(editor.to_daemon_config().health_cmd, Some(health_cmd));
    }

    #[test]
    fn an_edited_array_stays_an_array() {
        let mut editor = editor(HealthCmd::new(argv(&["pg_isready"])));
        set_health_cmd(&mut editor, "pg_isready -h 'my host'");
        assert!(editor.validate());
        assert_eq!(
            editor.to_daemon_config().health_cmd.unwrap().run,
            argv(&["pg_isready", "-h", "my host"])
        );
    }

    #[test]
    fn an_edited_array_must_still_parse() {
        let mut editor = editor(HealthCmd::new(argv(&["pg_isready"])));
        set_health_cmd(&mut editor, "pg_isready -h 'my host");
        assert!(!editor.validate());
        set_health_cmd(&mut editor, "exec pg_isready");
        assert!(!editor.validate());
    }

    #[test]
    fn a_string_stays_a_string() {
        let mut editor = editor(HealthCmd::new("curl -f http://localhost"));
        set_health_cmd(&mut editor, "curl -f 'http://localhost/a b'");
        assert!(editor.validate());
        assert_eq!(
            editor.to_daemon_config().health_cmd.unwrap().run,
            "curl -f 'http://localhost/a b'"
        );
    }
}
