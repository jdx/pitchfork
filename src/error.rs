//! Custom diagnostic error types for rich error reporting via jdx-err.
//!
//! This module provides structured error types that leverage jdx-err's diagnostic
//! features including error codes, help text, source code highlighting, and suggestions.

use jdx_err::{Diagnostic, Source, Span};
use std::io;
use std::path::PathBuf;
use thiserror::Error;

/// Errors related to daemon ID validation.
#[derive(Debug, Error, Diagnostic)]
pub enum DaemonIdError {
    #[error("daemon ID cannot be empty")]
    #[diagnostic(
        code(pitchfork::daemon::empty_id),
        url("https://pitchfork.jdx.dev/configuration"),
        help("provide a non-empty identifier for the daemon")
    )]
    Empty,

    #[error("daemon ID {component} cannot be empty")]
    #[diagnostic(
        code(pitchfork::daemon::empty_component),
        url("https://pitchfork.jdx.dev/configuration"),
        help("both namespace and name must be non-empty")
    )]
    EmptyComponent { component: String },

    #[error("daemon ID '{id}' contains path separator '{sep}'")]
    #[diagnostic(
        code(pitchfork::daemon::path_separator),
        url("https://pitchfork.jdx.dev/configuration"),
        help("daemon IDs cannot contain '/' or '\\' to prevent path traversal")
    )]
    PathSeparator { id: String, sep: char },

    #[error("daemon ID '{id}' contains parent directory reference '..'")]
    #[diagnostic(
        code(pitchfork::daemon::parent_dir_ref),
        url("https://pitchfork.jdx.dev/configuration"),
        help("daemon IDs cannot contain '..' to prevent path traversal")
    )]
    ParentDirRef { id: String },

    #[error("daemon ID '{id}' contains reserved sequence '--'")]
    #[diagnostic(
        code(pitchfork::daemon::reserved_sequence),
        url("https://pitchfork.jdx.dev/configuration"),
        help("'--' is reserved for internal path encoding; use single dashes instead")
    )]
    ReservedSequence { id: String },

    #[error("daemon ID component '{id}' starts or ends with a dash '-'")]
    #[diagnostic(
        code(pitchfork::daemon::leading_trailing_dash),
        url("https://pitchfork.jdx.dev/configuration"),
        help(
            "remove the leading or trailing dash (e.g. 'my-daemon' not '-my-daemon' or 'my-daemon-')"
        )
    )]
    LeadingTrailingDash { id: String },

    #[error("daemon ID '{id}' contains spaces")]
    #[diagnostic(
        code(pitchfork::daemon::contains_space),
        url("https://pitchfork.jdx.dev/configuration"),
        help("use hyphens or underscores instead of spaces (e.g., 'my-daemon' or 'my_daemon')")
    )]
    ContainsSpace { id: String },

    #[error("daemon ID cannot be '.'")]
    #[diagnostic(
        code(pitchfork::daemon::current_dir),
        url("https://pitchfork.jdx.dev/configuration"),
        help("'.' refers to the current directory; use a descriptive name instead")
    )]
    CurrentDir,

    #[error("daemon ID '{id}' contains non-printable or non-ASCII character")]
    #[diagnostic(
        code(pitchfork::daemon::invalid_chars),
        url("https://pitchfork.jdx.dev/configuration"),
        help(
            "daemon IDs must contain only printable ASCII characters (letters, numbers, hyphens, underscores, dots)"
        )
    )]
    InvalidChars { id: String },

    #[error("daemon ID '{id}' is missing namespace (expected format: namespace/name)")]
    #[diagnostic(
        code(pitchfork::daemon::missing_namespace),
        url("https://pitchfork.jdx.dev/configuration"),
        help("use qualified format like 'global/myapp' or 'project-name/daemon'")
    )]
    MissingNamespace { id: String },

    #[error("invalid safe path format '{path}' (expected namespace--name)")]
    #[diagnostic(
        code(pitchfork::daemon::invalid_safe_path),
        help("safe paths use '--' to separate namespace and name")
    )]
    InvalidSafePath { path: String },
}

/// Errors related to daemon operations.
#[derive(Debug, Error, Diagnostic)]
pub enum DaemonError {
    #[error("failed to stop daemon '{id}': {error}")]
    #[diagnostic(
        code(pitchfork::daemon::stop_failed),
        help("the process may be stuck or require manual intervention. Try: kill -9 <pid>")
    )]
    StopFailed { id: String, error: String },
}

/// Errors related to dependency resolution.
#[derive(Debug, Error, Diagnostic)]
pub enum DependencyError {
    #[error("daemon '{name}' not found in configuration")]
    #[diagnostic(
        code(pitchfork::deps::not_found),
        url("https://pitchfork.jdx.dev/configuration#depends")
    )]
    DaemonNotFound {
        name: String,
        #[help]
        suggestion: Option<String>,
    },

    #[error("daemon '{daemon}' depends on '{dependency}' which is not defined")]
    #[diagnostic(
        code(pitchfork::deps::missing_dependency),
        url("https://pitchfork.jdx.dev/configuration#depends"),
        help("add the missing daemon to your pitchfork.toml or remove it from the depends list")
    )]
    MissingDependency { daemon: String, dependency: String },

    #[error("circular dependency detected involving: {}", involved.join(", "))]
    #[diagnostic(
        code(pitchfork::deps::circular),
        url("https://pitchfork.jdx.dev/configuration#depends"),
        help("break the cycle by removing one of the dependencies")
    )]
    CircularDependency {
        /// The daemons involved in the cycle
        involved: Vec<String>,
    },
}

/// The message for a port found in use: on which local address, and by which
/// process. `pid` 0 means no process holding the port could be found, which
/// happens when it belongs to another user, whose sockets cannot be read, or
/// when no process owns the socket any more, as with a connection that was
/// never accepted or is still closing.
pub fn port_in_use_message(port: u16, address: Option<&str>, process: &str, pid: u32) -> String {
    let on = address.map(|a| format!(" on {a}")).unwrap_or_default();
    if pid == 0 {
        format!(
            "port {port} is already in use{on}, but no process holding it could be found; \
             it may belong to another user, or be a connection no process owns any more"
        )
    } else {
        format!("port {port} is already in use{on} by process '{process}' (PID: {pid})")
    }
}

/// Errors related to port binding and availability.
#[derive(Debug, Error, Diagnostic)]
pub enum PortError {
    #[error("{}", port_in_use_message(*port, address.as_deref(), process, *pid))]
    #[diagnostic(
        code(pitchfork::port::in_use),
        url("https://pitchfork.jdx.dev/configuration#port"),
        help(
            "choose a different port, stop the existing process, or enable auto_bump_port to automatically find an available port"
        )
    )]
    InUse {
        port: u16,
        /// The local address whose bind found the port taken.
        address: Option<String>,
        process: String,
        pid: u32,
    },

    #[error(
        "could not find an available port after {attempts} attempts starting from {start_port}"
    )]
    #[diagnostic(
        code(pitchfork::port::no_available_port),
        url("https://pitchfork.jdx.dev/configuration#port"),
        help("manually specify an available port or reduce the number of concurrent services")
    )]
    NoAvailablePort { start_port: u16, attempts: u32 },

    #[error("port {port} is reserved by daemon {daemon}")]
    #[diagnostic(
        code(pitchfork::port::claimed),
        url("https://pitchfork.jdx.dev/configuration#port"),
        help(
            "choose a different port or enable auto_bump_port to automatically find an available port"
        )
    )]
    Claimed { port: u16, daemon: String },
}

/// Error for TOML configuration parse failures with source code highlighting.
#[derive(Debug, Error, Diagnostic)]
pub enum ConfigParseError {
    #[error("failed to parse configuration")]
    #[diagnostic(code(pitchfork::config::parse_error))]
    TomlError {
        /// The source file contents for display
        #[source_code]
        src: Source,

        /// The location of the error in the source
        #[label("{message}")]
        span: Span,

        /// The error message from the TOML parser
        message: String,

        /// Additional help text
        #[help]
        help: Option<String>,
    },

    #[error("invalid daemon template '{template}' in {}: {reason}", path.display())]
    #[diagnostic(
        code(pitchfork::config::invalid_daemon_template),
        url("https://pitchfork.jdx.dev/guides/daemon-templates")
    )]
    InvalidDaemonTemplate {
        template: String,
        path: PathBuf,
        reason: String,
    },

    #[error("invalid daemon name '{name}' in {}", path.display())]
    #[diagnostic(
        code(pitchfork::config::invalid_daemon_name),
        url("https://pitchfork.jdx.dev/configuration"),
        help("daemon names must be valid identifiers without spaces, '--', or special characters")
    )]
    InvalidDaemonName {
        name: String,
        path: PathBuf,
        reason: String,
    },

    #[error(
        "daemon '{daemon}' in {} sets proxy_tls = \"passthrough\" but has no port",
        path.display()
    )]
    #[diagnostic(
        code(pitchfork::config::passthrough_without_port),
        url("https://pitchfork.jdx.dev/guides/port-management#tls-passthrough"),
        help(
            "TLS passthrough splices the raw stream to a port on 127.0.0.1, so the daemon's port must be known up front; add `port = <number>` to the daemon, or remove proxy_tls"
        )
    )]
    PassthroughWithoutPort { daemon: String, path: PathBuf },

    #[error(
        "daemon '{daemon}' in {} has an invalid proxy_path '{proxy_path}': {reason}",
        path.display()
    )]
    #[diagnostic(
        code(pitchfork::config::invalid_proxy_path),
        url("https://pitchfork.jdx.dev/reference/configuration#proxy-path"),
        help("use a literal path prefix such as \"/api\"")
    )]
    InvalidProxyPath {
        daemon: String,
        proxy_path: String,
        reason: &'static str,
        path: PathBuf,
    },

    #[error(
        "daemon '{daemon}' in {} sets both proxy_path and proxy_tls = \"passthrough\"",
        path.display()
    )]
    #[diagnostic(
        code(pitchfork::config::proxy_path_with_passthrough),
        url("https://pitchfork.jdx.dev/reference/configuration#proxy-path"),
        help(
            "the proxy does not decrypt passthrough connections, so it cannot see the path; remove one of the two"
        )
    )]
    ProxyPathWithPassthrough { daemon: String, path: PathBuf },

    #[error("daemon '{daemon}' in {} has an empty run array", path.display())]
    #[diagnostic(
        code(pitchfork::config::empty_run),
        url("https://pitchfork.jdx.dev/reference/configuration#run-required"),
        help("the first element of `run` is the program to start; give it one, or use a string")
    )]
    EmptyRunArgv { daemon: String, path: PathBuf },

    #[error(
        "daemon '{daemon}' in {} starts its run array with \"exec\"",
        path.display()
    )]
    #[diagnostic(
        code(pitchfork::config::exec_in_run_array),
        url("https://pitchfork.jdx.dev/reference/configuration#run-required"),
        help(
            "a run array starts the program directly, without a shell, so there is no shell for `exec` to replace; remove \"exec\" and start the array with the program"
        )
    )]
    ExecInRunArgv { daemon: String, path: PathBuf },

    #[error(
        "daemon '{daemon}' in {} has no program in its ready_cmd array",
        path.display()
    )]
    #[diagnostic(
        code(pitchfork::config::empty_ready_cmd),
        url("https://pitchfork.jdx.dev/reference/configuration#ready-cmd"),
        help(
            "the first element of a `ready_cmd` array is the program to run; give it one, or use a string"
        )
    )]
    EmptyReadyCmdArgv { daemon: String, path: PathBuf },

    #[error(
        "daemon '{daemon}' in {} starts its ready_cmd array with \"exec\"",
        path.display()
    )]
    #[diagnostic(
        code(pitchfork::config::exec_in_ready_cmd_array),
        url("https://pitchfork.jdx.dev/reference/configuration#ready-cmd"),
        help(
            "a ready_cmd array runs the program directly, without a shell, so there is no shell for `exec` to replace; remove \"exec\" and start the array with the program"
        )
    )]
    ExecInReadyCmdArgv { daemon: String, path: PathBuf },

    #[error(
        "daemon '{daemon}' in {} has no program in its health_cmd array",
        path.display()
    )]
    #[diagnostic(
        code(pitchfork::config::empty_health_cmd),
        url("https://pitchfork.jdx.dev/reference/configuration#health-cmd"),
        help(
            "the first element of a `health_cmd` array is the program to run; give it one, or use a string"
        )
    )]
    EmptyHealthCmdArgv { daemon: String, path: PathBuf },

    #[error(
        "daemon '{daemon}' in {} starts its health_cmd array with \"exec\"",
        path.display()
    )]
    #[diagnostic(
        code(pitchfork::config::exec_in_health_cmd_array),
        url("https://pitchfork.jdx.dev/reference/configuration#health-cmd"),
        help(
            "a health_cmd array runs the program directly, without a shell, so there is no shell for `exec` to replace; remove \"exec\" and start the array with the program"
        )
    )]
    ExecInHealthCmdArgv { daemon: String, path: PathBuf },

    #[error(
        "daemon '{daemon}' in {} sets proxy_tls_port = {port}, which is not one of its ports {declared:?}",
        path.display()
    )]
    #[diagnostic(
        code(pitchfork::config::proxy_port_not_declared),
        url(
            "https://pitchfork.jdx.dev/guides/port-management#choosing-a-port-on-a-multi-port-daemon"
        ),
        help(
            "the proxy hostname maps to one of the daemon's own ports, so name a port from `port`, or add this one to it"
        )
    )]
    ProxyPortNotDeclared {
        daemon: String,
        port: u16,
        declared: Vec<u16>,
        path: PathBuf,
    },

    #[error(
        "daemon '{daemon}' in {} sets {key} = 0, which is not a port a hostname can be routed to",
        path.display()
    )]
    #[diagnostic(
        code(pitchfork::config::proxy_port_zero),
        url(
            "https://pitchfork.jdx.dev/guides/port-management#choosing-a-port-on-a-multi-port-daemon"
        ),
        help(
            "port 0 asks the operating system to pick a port, so there is no fixed port for the proxy to send a hostname to; name the port the daemon actually listens on"
        )
    )]
    ProxyPortZero {
        daemon: String,
        key: &'static str,
        path: PathBuf,
    },

    #[error(
        "invalid dependency '{dependency}' in daemon '{daemon}' ({}): {reason}",
        path.display()
    )]
    #[diagnostic(
        code(pitchfork::config::invalid_dependency),
        url("https://pitchfork.jdx.dev/configuration#depends"),
        help(
            "dependency IDs must be valid daemon IDs; use 'name' for same namespace or 'namespace/name' for cross-namespace"
        )
    )]
    InvalidDependency {
        daemon: String,
        dependency: String,
        path: PathBuf,
        reason: String,
    },

    #[error(
        "daemon '{daemon}' in {} sets oneshot = true together with {}",
        path.display(),
        conflicts.join(", ")
    )]
    #[diagnostic(
        code(pitchfork::config::oneshot_conflict),
        url("https://pitchfork.jdx.dev/guides/ready-checks#oneshot-tasks"),
        help(
            "a oneshot daemon is ready when its process exits 0, so readiness and health checks do not apply; remove them or drop oneshot = true"
        )
    )]
    OneshotConflict {
        daemon: String,
        path: PathBuf,
        conflicts: Vec<String>,
    },

    #[error(
        "namespace collision: '{}' and '{}' both resolve to namespace '{ns}'",
        path_a.display(),
        path_b.display()
    )]
    #[diagnostic(
        code(pitchfork::config::namespace_collision),
        url("https://pitchfork.jdx.dev/concepts/namespaces"),
        help(
            "rename one of the directories so that no two project configs share the same namespace"
        )
    )]
    NamespaceCollision {
        path_a: PathBuf,
        path_b: PathBuf,
        ns: String,
    },

    #[error(
        "invalid namespace '{namespace}' in {}: {reason}",
        path.display()
    )]
    #[diagnostic(
        code(pitchfork::config::invalid_namespace),
        url("https://pitchfork.jdx.dev/concepts/namespaces"),
        help(
            "set a valid top-level namespace in your pitchfork.toml, e.g. namespace = \"my-project\""
        )
    )]
    InvalidNamespace {
        path: PathBuf,
        namespace: String,
        reason: String,
    },
}

impl ConfigParseError {
    /// Create a new ConfigParseError from a toml parse error
    pub fn from_toml_error(path: &std::path::Path, contents: String, err: toml::de::Error) -> Self {
        let message = err.message().to_string();

        // Try to get span information from the TOML error
        let span = err
            .span()
            .map(Span::from)
            .unwrap_or_else(|| Span::from(0..0));

        Self::TomlError {
            src: Source::new(path.display().to_string(), contents),
            span,
            message,
            help: Some("check TOML syntax at https://toml.io".to_string()),
        }
    }
}

/// Errors related to file operations (config and state files).
#[derive(Debug, Error, Diagnostic)]
pub enum FileError {
    #[error("failed to read file: {}", path.display())]
    #[diagnostic(code(pitchfork::file::read_error))]
    ReadError {
        path: PathBuf,
        #[source]
        source: io::Error,
    },

    #[error("failed to write file: {}", path.display())]
    #[diagnostic(code(pitchfork::file::write_error))]
    WriteError {
        path: PathBuf,
        #[help]
        details: Option<String>,
    },

    #[error("failed to serialize data for file: {}", path.display())]
    #[diagnostic(
        code(pitchfork::file::serialize_error),
        help("this is likely an internal error; please report it")
    )]
    SerializeError {
        path: PathBuf,
        #[source]
        source: toml::ser::Error,
    },

    #[error("no file path specified")]
    #[diagnostic(
        code(pitchfork::file::no_path),
        help("ensure a pitchfork.toml file exists in your project or specify a path")
    )]
    NoPath,
}

/// Errors related to IPC communication with the supervisor.
#[derive(Debug, Error, Diagnostic)]
pub enum IpcError {
    #[error("failed to connect to supervisor after {attempts} attempts")]
    #[diagnostic(
        code(pitchfork::ipc::connection_failed),
        url("https://pitchfork.jdx.dev/supervisor")
    )]
    ConnectionFailed {
        attempts: u32,
        #[source]
        source: Option<io::Error>,
        #[help]
        help: String,
    },

    /// The socket path does not fit in `sockaddr_un.sun_path`.
    #[cfg(unix)]
    #[error(
        "the supervisor socket path is too long: {len} bytes, but this platform allows {limit}"
    )]
    #[diagnostic(
        code(pitchfork::ipc::socket_path_too_long),
        url("https://pitchfork.jdx.dev/reference/file-locations"),
        help("{help}")
    )]
    SocketPathTooLong {
        path: PathBuf,
        len: usize,
        limit: usize,
        help: String,
    },

    #[error("IPC request timed out after {seconds}s")]
    #[diagnostic(
        code(pitchfork::ipc::timeout),
        url("https://pitchfork.jdx.dev/supervisor"),
        help(
            "the supervisor may be unresponsive or overloaded.\nCheck supervisor status: pitchfork supervisor status\nView logs: pitchfork logs"
        )
    )]
    Timeout { seconds: u64 },

    #[error("IPC connection closed unexpectedly")]
    #[diagnostic(
        code(pitchfork::ipc::connection_closed),
        url("https://pitchfork.jdx.dev/supervisor"),
        help(
            "the supervisor may have crashed or been stopped.\nRestart with: pitchfork supervisor start"
        )
    )]
    ConnectionClosed,

    #[error("failed to read IPC response")]
    #[diagnostic(code(pitchfork::ipc::read_failed))]
    ReadFailed {
        #[source]
        source: io::Error,
    },

    #[error("failed to send IPC request")]
    #[diagnostic(code(pitchfork::ipc::send_failed))]
    SendFailed {
        #[source]
        source: io::Error,
    },

    #[error("unexpected response from supervisor: expected {expected}, got {actual}")]
    #[diagnostic(
        code(pitchfork::ipc::unexpected_response),
        help("this may indicate a version mismatch between the CLI and supervisor")
    )]
    UnexpectedResponse { expected: String, actual: String },

    #[error("IPC message is invalid: {reason}")]
    #[diagnostic(code(pitchfork::ipc::invalid_message))]
    InvalidMessage { reason: String },
}

/// A collection of multiple errors that occurred during validation or processing.
///
/// This is useful when you want to collect and report all validation errors at once
/// instead of failing on the first error.
#[derive(Debug, Error)]
#[error("multiple errors occurred ({} total)", errors.len())]
#[allow(dead_code)]
pub struct MultipleErrors {
    pub errors: Vec<Box<dyn Diagnostic + Send + Sync + 'static>>,
}

impl Diagnostic for MultipleErrors {
    fn code(&self) -> Option<std::borrow::Cow<'_, str>> {
        Some(std::borrow::Cow::Borrowed("pitchfork::multiple_errors"))
    }

    fn related(&self) -> Vec<&dyn Diagnostic> {
        self.errors
            .iter()
            .map(|e| e.as_ref() as &dyn Diagnostic)
            .collect()
    }
}

#[allow(dead_code)]
impl MultipleErrors {
    /// Create a new MultipleErrors from a vector of diagnostics
    pub fn new(errors: Vec<Box<dyn Diagnostic + Send + Sync + 'static>>) -> Self {
        Self { errors }
    }

    /// Returns true if there are no errors
    pub fn is_empty(&self) -> bool {
        self.errors.is_empty()
    }

    /// Returns the number of errors
    pub fn len(&self) -> usize {
        self.errors.len()
    }
}

/// Find the most similar daemon name for suggestions.
pub fn find_similar_daemon<'a>(
    name: &str,
    available: impl Iterator<Item = &'a str>,
) -> Option<String> {
    use fuzzy_matcher::FuzzyMatcher;
    use fuzzy_matcher::skim::SkimMatcherV2;

    let matcher = SkimMatcherV2::default();
    available
        .filter_map(|candidate| {
            matcher
                .fuzzy_match(candidate, name)
                .map(|score| (candidate, score))
        })
        .max_by_key(|(_, score)| *score)
        .filter(|(_, score)| *score > 0)
        .map(|(candidate, _)| format!("did you mean '{candidate}'?"))
}

#[cfg(test)]
mod tests {
    #[test]
    fn port_in_use_message_names_the_address_and_the_holder() {
        assert_eq!(
            port_in_use_message(3000, Some("127.0.0.1"), "node", 42),
            "port 3000 is already in use on 127.0.0.1 by process 'node' (PID: 42)"
        );
        // No listening process found: say so instead of naming "unknown".
        let message = port_in_use_message(3000, Some("0.0.0.0"), "unknown", 0);
        assert!(message.starts_with("port 3000 is already in use on 0.0.0.0, but no process"));
        assert!(!message.contains("unknown"));
        // A supervisor that does not report the address.
        assert_eq!(
            port_in_use_message(3000, None, "node", 42),
            "port 3000 is already in use by process 'node' (PID: 42)"
        );
    }

    use super::*;

    #[test]
    fn test_daemon_id_error_display() {
        let err = DaemonIdError::Empty;
        assert_eq!(err.to_string(), "daemon ID cannot be empty");

        let err = DaemonIdError::PathSeparator {
            id: "foo/bar".to_string(),
            sep: '/',
        };
        assert_eq!(
            err.to_string(),
            "daemon ID 'foo/bar' contains path separator '/'"
        );

        let err = DaemonIdError::ContainsSpace {
            id: "my app".to_string(),
        };
        assert_eq!(err.to_string(), "daemon ID 'my app' contains spaces");
    }

    #[test]
    fn test_dependency_error_display() {
        let err = DependencyError::DaemonNotFound {
            name: "postgres".to_string(),
            suggestion: None,
        };
        assert_eq!(
            err.to_string(),
            "daemon 'postgres' not found in configuration"
        );

        let err = DependencyError::MissingDependency {
            daemon: "api".to_string(),
            dependency: "db".to_string(),
        };
        assert_eq!(
            err.to_string(),
            "daemon 'api' depends on 'db' which is not defined"
        );

        let err = DependencyError::CircularDependency {
            involved: vec!["a".to_string(), "b".to_string(), "c".to_string()],
        };
        assert!(err.to_string().contains("circular dependency"));
        assert!(err.to_string().contains("a, b, c"));
    }

    #[test]
    fn test_find_similar_daemon() {
        let daemons = ["postgres", "redis", "api", "worker"];

        // Close match
        let suggestion = find_similar_daemon("postgre", daemons.iter().copied());
        assert_eq!(suggestion, Some("did you mean 'postgres'?".to_string()));

        // No reasonable match
        let suggestion = find_similar_daemon("xyz123", daemons.iter().copied());
        assert!(suggestion.is_none());
    }

    #[test]
    fn test_file_error_display() {
        let err = FileError::ReadError {
            path: PathBuf::from("/path/to/config.toml"),
            source: io::Error::new(io::ErrorKind::NotFound, "file not found"),
        };
        assert!(err.to_string().contains("failed to read file"));
        assert!(err.to_string().contains("config.toml"));

        let err = FileError::NoPath;
        assert!(err.to_string().contains("no file path"));
    }

    #[test]
    fn test_ipc_error_display() {
        let err = IpcError::ConnectionFailed {
            attempts: 5,
            source: None,
            help: "ensure the supervisor is running".to_string(),
        };
        assert!(err.to_string().contains("failed to connect"));
        assert!(err.to_string().contains("5 attempts"));

        let err = IpcError::Timeout { seconds: 30 };
        assert!(err.to_string().contains("timed out"));
        assert!(err.to_string().contains("30s"));

        let err = IpcError::UnexpectedResponse {
            expected: "Ok".to_string(),
            actual: "Error".to_string(),
        };
        assert!(err.to_string().contains("unexpected response"));
        assert!(err.to_string().contains("Ok"));
        assert!(err.to_string().contains("Error"));
    }

    #[test]
    fn test_config_parse_error() {
        let contents = "[daemons.test]\nrun = ".to_string();
        let err = toml::from_str::<toml::Value>(&contents).unwrap_err();
        let parse_err =
            ConfigParseError::from_toml_error(std::path::Path::new("test.toml"), contents, err);

        assert!(parse_err.to_string().contains("failed to parse"));
    }

    #[test]
    fn test_multiple_errors() {
        let errors: Vec<Box<dyn Diagnostic + Send + Sync>> = vec![
            Box::new(DaemonIdError::Empty),
            Box::new(DaemonIdError::CurrentDir),
        ];
        let multi = MultipleErrors::new(errors);

        assert_eq!(multi.len(), 2);
        assert!(!multi.is_empty());
        assert!(multi.to_string().contains("2 total"));
    }
}
