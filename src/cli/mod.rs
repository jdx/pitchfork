use crate::Result;
use miette::IntoDiagnostic as _;
use std::ffi::{OsStr, OsString};
use tokio::io::AsyncWriteExt as _;
use usage_rs::Cli;

mod activate;
mod api_schema;
mod boot;
mod budget;
mod cd;
mod clean;
mod command_effects;
mod completion;
mod config;
mod daemons;
mod disable;
mod enable;
mod exec;
mod interactive;
mod interrupt;
pub mod json_output;
mod list;
pub mod log_sink;
pub mod logs;
mod mcp;
mod project;
mod proxy;
mod resources;
mod restart;
mod run;
mod schema;
mod settings;
mod shell_exec;
mod sponsors;
mod start;
mod status;
mod stop;
mod supervisor;
mod trust;
mod tui;
mod usage;
mod wait;

#[derive(Debug, usage_rs::Cli)]
#[usage(
    name = "pitchfork",
    version = env!("CARGO_PKG_VERSION"),
    about = env!("CARGO_PKG_DESCRIPTION"),
    completion,
    unknown_flags = "error",
    arg_required_else_help,
    config = crate::settings::Settings
)]
struct Cli {
    #[usage(subcommand)]
    command: Commands,
}

#[derive(Debug, usage_rs::Subcommands)]
#[allow(clippy::large_enum_variant)]
enum Commands {
    Activate(activate::Activate),
    #[usage(hide)]
    ApiSchema(api_schema::ApiSchema),
    Boot(boot::Boot),
    Budget(budget::Budget),
    #[usage(hide)]
    Cd(cd::Cd),
    #[usage(alias = "c")]
    Clean(clean::Clean),
    #[usage(alias = "daemon")]
    Daemons(daemons::Daemons),
    /// Generate shell completions
    Completion(usage_rs::completion::Completion),
    Config(config::Config),
    #[usage(alias = "d")]
    Disable(disable::Disable),
    #[usage(alias = "e")]
    Enable(enable::Enable),
    Exec(exec::Exec),
    #[usage(hide)]
    Interrupt(interrupt::Interrupt),
    #[usage(alias = "ls")]
    List(list::List),
    #[usage(hide)]
    LogSink(log_sink::LogSink),
    #[usage(alias = "l")]
    Logs(logs::Logs),
    Mcp(mcp::Mcp),
    Proxy(proxy::Proxy),
    Project(project::Project),
    Resources(resources::Resources),
    Restart(restart::Restart),
    #[usage(alias = "r")]
    Run(run::Run),
    #[usage(hide)]
    Schema(schema::Schema),
    #[usage(hide)]
    ShellExec(shell_exec::ShellExec),
    #[usage(alias = "setting")]
    Settings(settings::Settings),
    Sponsors(sponsors::Sponsors),
    #[usage(alias = "s")]
    Start(start::Start),
    #[usage(alias = "stat")]
    Status(status::Status),
    #[usage(alias = "kill")]
    Stop(stop::Stop),
    #[usage(alias = "sup")]
    Supervisor(supervisor::Supervisor),
    Trust(trust::Trust),
    Tui(tui::Tui),
    #[usage(hide)]
    Usage(usage::Usage),
    #[usage(alias = "w")]
    Wait(wait::Wait),
    #[usage(external_subcommand)]
    Fallback(Vec<OsString>),
}

/// Parses tokens captured by the implicit subcommand fallback as a
/// `pitchfork start` invocation, so usage/help/error output reflects that.
#[derive(Debug, usage_rs::Cli)]
#[usage(
    name = "pitchfork",
    bin = "pitchfork start",
    version = env!("CARGO_PKG_VERSION"),
    long_about = start::LONG_ABOUT,
    unknown_flags = "error"
)]
struct StartFallback {
    #[usage(flatten)]
    start: start::Start,
}

fn fallback_failure(argv: &[&OsStr], error: &usage_rs::Error<'_, '_>) -> (String, i32) {
    (
        usage_rs::render_failure(StartFallback::spec(), argv, error),
        2,
    )
}

/// A parsed invocation chooses its runtime before any worker threads start.
pub struct Invocation {
    // None is the internal completion protocol, which bypasses command parsing.
    command: Option<Commands>,
}

impl Invocation {
    /// Parse the process arguments, preserving the internal completion protocol.
    pub fn parse() -> Self {
        let command =
            if std::env::args_os().nth(1).as_deref() == Some(OsStr::new("__complete_word__")) {
                None
            } else {
                Some(Cli::parse().command)
            };
        Self { command }
    }

    /// Build the runtime appropriate for this already-parsed invocation.
    pub fn runtime(&self) -> Result<tokio::runtime::Runtime> {
        // Starting workers for these generators makes instruction counts depend
        // on allocator arenas and consolidation during concurrent startup/shutdown.
        let mut builder = match &self.command {
            Some(Commands::Schema(_) | Commands::Usage(_) | Commands::ApiSchema(_)) => {
                tokio::runtime::Builder::new_current_thread()
            }
            _ => tokio::runtime::Builder::new_multi_thread(),
        };
        builder.enable_all().build().into_diagnostic()
    }

    /// Execute within a runtime; async library callers may supply their own.
    pub async fn run(self) -> Result<()> {
        match self.command {
            Some(command) => dispatch(command).await,
            // Preserve the public async entry point and completion protocol,
            // whose argv format bypasses normal command parsing.
            None => run().await,
        }
    }
}

pub async fn run() -> Result<()> {
    let argv: Vec<OsString> = std::env::args_os().collect();
    if argv.get(1).and_then(|arg| arg.to_str()) == Some("__complete_word__") {
        if let Some(answer) = completion::app().completion_request(&argv[1..]).await {
            print!("{answer}");
        }
        return Ok(());
    }

    let args = Cli::parse();
    dispatch(args.command).await
}

async fn dispatch(command: Commands) -> Result<()> {
    match command {
        Commands::Activate(activate) => activate.run().await,
        Commands::Boot(boot) => boot.run().await,
        Commands::Budget(budget) => budget.run().await,
        Commands::Cd(cd) => cd.run().await,
        Commands::Clean(clean) => clean.run().await,
        Commands::Daemons(daemons) => daemons.run().await,
        Commands::Completion(completion) => completion::run(completion).await,
        Commands::Config(config) => config.run().await,
        Commands::Disable(disable) => disable.run().await,
        Commands::Enable(enable) => enable.run().await,
        Commands::Exec(exec) => exec.run().await,
        Commands::Interrupt(interrupt) => interrupt.run().await,
        Commands::List(list) => list.run().await,
        Commands::LogSink(log_sink) => log_sink.run().await,
        Commands::Logs(logs) => logs.run().await,
        Commands::Mcp(mcp) => mcp.run().await,
        Commands::Proxy(proxy) => proxy.run().await,
        Commands::Project(project) => project.run().await,
        Commands::Resources(resources) => resources.run().await,
        Commands::Restart(restart) => restart.run().await,
        Commands::Run(run) => run.run().await,
        Commands::ApiSchema(api_schema) => api_schema.run().await,
        Commands::Schema(schema) => schema.run().await,
        Commands::ShellExec(shell_exec) => shell_exec.run().await,
        Commands::Settings(settings) => settings.run().await,
        Commands::Sponsors(_) => sponsors::Sponsors::run().await,
        Commands::Start(start) => start.run().await,
        Commands::Status(status) => status.run().await,
        Commands::Stop(stop) => stop.run().await,
        Commands::Supervisor(supervisor) => supervisor.run().await,
        Commands::Trust(trust) => trust.run().await,
        Commands::Tui(tui) => tui.run().await,
        Commands::Usage(usage) => usage.run().await,
        Commands::Wait(wait) => wait.run().await,
        Commands::Fallback(tokens) => {
            let argv: Vec<_> = tokens.iter().map(OsString::as_os_str).collect();
            match StartFallback::parse_from(&argv) {
                Ok(fallback) => fallback.start.run().await,
                Err(usage_rs::Error::Help { cmd, long }) => {
                    let rendered = usage_rs::help::render(StartFallback::spec(), cmd, long)
                        .expect("derived help metadata should render");
                    let mut stdout = tokio::io::stdout();
                    stdout
                        .write_all(rendered.as_bytes())
                        .await
                        .into_diagnostic()?;
                    stdout.flush().await.into_diagnostic()?;
                    Ok(())
                }
                Err(usage_rs::Error::Version { .. }) => {
                    let rendered = format!("pitchfork {}\n", env!("CARGO_PKG_VERSION"));
                    let mut stdout = tokio::io::stdout();
                    stdout
                        .write_all(rendered.as_bytes())
                        .await
                        .into_diagnostic()?;
                    stdout.flush().await.into_diagnostic()?;
                    Ok(())
                }
                Err(error) => {
                    let (rendered, status) = fallback_failure(&argv, &error);
                    eprint!("{rendered}");
                    std::process::exit(status);
                }
            }
        }
    }
}

/// Drain and display any pending notifications from the supervisor.
///
/// Notifications are queued by the supervisor for events that happen
/// asynchronously (e.g. proxy bind failure) and would otherwise be invisible
/// to CLI users.  Call this at the end of user-facing commands that connect
/// to the supervisor via IPC.
pub(crate) async fn drain_notifications(ipc: &crate::ipc::client::IpcClient) {
    use log::LevelFilter;
    if let Ok(notifications) = ipc.get_notifications().await {
        for (level, msg) in notifications {
            match level {
                LevelFilter::Trace => trace!("{msg}"),
                LevelFilter::Debug => debug!("{msg}"),
                LevelFilter::Info => info!("{msg}"),
                LevelFilter::Warn => warn!("{msg}"),
                LevelFilter::Error => error!("{msg}"),
                _ => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;

    #[test]
    fn runtime_flavor_follows_the_parsed_command() {
        use tokio::runtime::RuntimeFlavor::{CurrentThread, MultiThread};
        for (words, expected) in [
            (vec!["schema"], CurrentThread),
            (vec!["usage"], CurrentThread),
            (vec!["api-schema"], CurrentThread),
            (vec!["logs", "-f"], MultiThread),
            (vec!["s", "api"], MultiThread),
            (vec!["sup", "status"], MultiThread),
            (vec!["mydaemon", "--force"], MultiThread),
            (vec!["completion", "bash"], MultiThread),
        ] {
            let argv: Vec<_> = words.iter().map(OsStr::new).collect();
            let invocation = Invocation {
                command: Some(Cli::parse_from(&argv).unwrap().command),
            };
            let runtime = invocation.runtime().unwrap();
            runtime.block_on(async {
                assert_eq!(tokio::runtime::Handle::current().runtime_flavor(), expected);
                assert_eq!(tokio::spawn(async { 7 }).await.unwrap(), 7);
            });
        }
        let invocation = Invocation { command: None };
        assert_eq!(
            invocation.runtime().unwrap().handle().runtime_flavor(),
            MultiThread
        );
    }

    #[test]
    fn log_tail_spellings_and_command_alias_are_preserved() {
        for command in ["logs", "l"] {
            for spelling in ["-t", "-f", "--tail", "--follow"] {
                let argv = [OsStr::new(command), OsStr::new(spelling)];
                let parsed = Cli::parse_from(&argv).unwrap();
                let Commands::Logs(logs) = parsed.command else {
                    panic!("expected logs");
                };
                assert!(logs.tail, "{command} {spelling} must enable tail");
            }
        }
        let argv = [OsStr::new("logs")];
        let Commands::Logs(logs) = Cli::parse_from(&argv).unwrap().command else {
            panic!("expected logs");
        };
        assert!(!logs.tail);
        assert!(Cli::to_kdl().contains("-t -f --tail --follow"));
    }

    #[test]
    fn bare_invocation_requests_help_instead_of_entering_the_start_fallback() {
        assert!(matches!(
            Cli::parse_from(&[]),
            Err(usage_rs::Error::MissingArgsHelp { .. })
        ));
    }

    #[test]
    fn help_topics_are_claimed_before_the_external_start_fallback() {
        assert!(matches!(
            Cli::parse_from(&[OsStr::new("help")]),
            Err(usage_rs::Error::Help { .. })
        ));
        assert!(matches!(
            Cli::parse_from(&[OsStr::new("help"), OsStr::new("start")]),
            Err(usage_rs::Error::Help { .. })
        ));
    }

    #[test]
    fn unknown_subcommand_captured_as_fallback() {
        let argv = [OsStr::new("mydaemon"), OsStr::new("--force")];
        let args = Cli::parse_from(&argv).unwrap();
        match args.command {
            Commands::Fallback(tokens) => {
                assert_eq!(
                    tokens,
                    vec![OsString::from("mydaemon"), OsString::from("--force")]
                );
            }
            _ => panic!("expected Fallback variant, got {:?}", args.command),
        }
    }

    #[test]
    fn unknown_subcommand_captures_multiple_args() {
        let argv = [
            OsStr::new("api"),
            OsStr::new("worker"),
            OsStr::new("--force"),
        ];
        let args = Cli::parse_from(&argv).unwrap();
        match args.command {
            Commands::Fallback(tokens) => {
                assert_eq!(
                    tokens,
                    vec![
                        OsString::from("api"),
                        OsString::from("worker"),
                        OsString::from("--force")
                    ]
                );
            }
            _ => panic!("expected Fallback variant, got {:?}", args.command),
        }
    }

    #[test]
    fn known_start_parses_as_start() {
        let argv = [OsStr::new("start"), OsStr::new("mydaemon")];
        let args = Cli::parse_from(&argv).unwrap();
        match args.command {
            Commands::Start(_) => {}
            _ => panic!("expected Start variant, got {:?}", args.command),
        }
    }

    #[test]
    fn start_alias_still_works() {
        let argv = [OsStr::new("s"), OsStr::new("mydaemon")];
        let args = Cli::parse_from(&argv).unwrap();
        match args.command {
            Commands::Start(_) => {}
            _ => panic!("expected Start variant, got {:?}", args.command),
        }
    }

    #[test]
    fn fallback_reparse_as_start() {
        let argv = [OsStr::new("mydaemon"), OsStr::new("--force")];
        StartFallback::parse_from(&argv).expect("should re-parse captured tokens as Start");
    }

    #[test]
    fn fallback_reparse_rejects_invalid_start_flag() {
        let argv = [OsStr::new("mydaemon"), OsStr::new("--not-a-start-flag")];
        let result = StartFallback::parse_from(&argv);
        assert!(
            result.is_err(),
            "expected re-parse to fail for invalid Start flag"
        );
    }

    #[test]
    fn fallback_invalid_start_usage_renders_pitchfork_start() {
        let argv = [OsStr::new("mydaemon"), OsStr::new("--not-a-start-flag")];
        let err = StartFallback::parse_from(&argv).unwrap_err();
        let (rendered, status) = fallback_failure(&argv, &err);
        assert_eq!(status, 2);
        assert!(
            rendered.contains("Usage: pitchfork start"),
            "expected usage to contain 'pitchfork start', got: {rendered}"
        );
    }

    #[test]
    fn fallback_help_shows_start_long_about() {
        let argv = [OsStr::new("mydaemon"), OsStr::new("--help")];
        let usage_rs::Error::Help { cmd, long } = StartFallback::parse_from(&argv).unwrap_err()
        else {
            panic!("expected help")
        };
        let rendered = usage_rs::help::render(StartFallback::spec(), cmd, long).unwrap();
        assert!(
            rendered.contains("Examples:"),
            "expected help to include Start long_about examples, got: {rendered}"
        );
        assert!(
            rendered.contains("pitchfork start api"),
            "expected help to reference `pitchfork start api`, got: {rendered}"
        );
    }
}
