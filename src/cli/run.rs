use crate::cli::logs::{ReadyCheckType, create_ready_check_job, stream_startup_logs};
use crate::ipc::batch::{StartOptions, update_job_with_result};
use crate::ipc::client::IpcClient;
use crate::pitchfork_toml::PitchforkToml;
use crate::settings::settings;
use crate::{Result, env};
use jdx_err::bail;

/// Runs a one-off daemon
#[derive(Debug, usage_rs::Args)]
#[usage(
    verbatim_doc_comment,
    long_about = "\
Runs a one-off daemon

Runs a command as a managed daemon without needing a pitchfork.toml.
The daemon is tracked by pitchfork and can be monitored with `pitchfork status`.

Examples:

    pitchfork run api -- npm run dev
                                  Run npm as daemon named 'api'
    pitchfork run api -f -- npm run dev
                                  Force restart if 'api' is running
    pitchfork run api --retry 3 -- ./server
                                  Restart up to 3 times on failure
    pitchfork run api -d 5 -- ./server
                                  Wait 5 seconds for ready check
    pitchfork run api -o 'Listening' -- ./server
                                  Wait for output pattern before ready
    pitchfork run api --http http://localhost:8080/health -- ./server
                                  Wait for HTTP endpoint to return 2xx
    pitchfork run api --port 8080 -- ./server
                                  Wait for TCP port to be listening"
)]
pub struct Run {
    /// Name of the daemon to run
    id: String,
    /// Command and arguments to run (after --)
    #[usage(double_dash = "required")]
    run: Vec<String>,
    /// Stop the daemon if it is already running
    #[usage(short, long)]
    force: bool,
    /// Number of times to retry on error exit
    #[usage(long, default = "0")]
    retry: u32,
    /// Delay in seconds before considering daemon ready (default: 3 seconds)
    #[usage(short, long)]
    delay: Option<u64>,
    /// Wait until output matches this regex pattern before considering daemon ready
    #[usage(short, long)]
    output: Option<String>,
    /// Wait until HTTP endpoint returns 2xx status before considering daemon ready
    #[usage(long)]
    http: Option<String>,
    /// Wait until TCP port is listening before considering daemon ready
    #[usage(long)]
    port: Option<u16>,
    /// Port(s) the daemon is expected to bind to (can be specified multiple times or comma-separated)
    #[usage(long = "expected-port", delimiter = ',')]
    expected_port: Vec<u16>,
    /// Automatically find an available port if the expected port is in use
    #[usage(long, value_name = "BUMP")]
    bump: Option<Option<u32>>,
    /// Shell command to poll for readiness (exit code 0 = ready)
    #[usage(long)]
    cmd: Option<String>,
    /// Shell command to poll for health (exit code 0 = healthy)
    #[usage(long)]
    health_cmd: Option<String>,
    /// HTTP endpoint URL to poll for health
    #[usage(long)]
    health_http: Option<String>,
    /// TCP port to probe for health (connection success = healthy)
    #[usage(long)]
    health_port: Option<u16>,
    /// Suppress startup log output
    #[usage(short, long)]
    quiet: bool,
}

impl Run {
    pub async fn run(&self) -> Result<()> {
        if self.run.is_empty() {
            bail!("No command provided");
        }

        let ipc = IpcClient::connect(true).await?;

        let opts = StartOptions {
            if_changed: false,
            force: self.force,
            // `run` is always a person asking for this command now.
            on_directory_enter: false,
            shell_pid: None,
            delay: self.delay,
            output: self.output.clone(),
            http: self.http.clone(),
            port: self.port,
            cmd: self.cmd.clone(),
            health_cmd: self.health_cmd.clone(),
            health_http: self.health_http.clone(),
            health_port: self.health_port,
            expected_port: (!self.expected_port.is_empty()).then_some(self.expected_port.clone()),
            auto_bump_port: match self.bump {
                None => None,
                Some(None) => Some(crate::config_types::PortBump(
                    settings().default_port_bump_attempts(),
                )),
                Some(Some(n)) => Some(crate::config_types::PortBump(n)),
            },
            retry: Some(crate::config_types::Retry(self.retry)),
            quiet: self.quiet,
            proxy_idle: None,
        };

        // Resolve ID, allowing unconfigured short IDs as ad-hoc global daemons.
        let daemon_id = PitchforkToml::resolve_id_allow_adhoc(&self.id)?;

        // Create progress job for ready check (unless --quiet)
        let job = if !self.quiet {
            let check_type = if let Some(ref pattern) = self.output {
                ReadyCheckType::Output(pattern.clone())
            } else if let Some(ref url) = self.http {
                ReadyCheckType::Http(url.clone())
            } else if let Some(port) = self.port {
                ReadyCheckType::Port(port)
            } else if let Some(ref cmd) = self.cmd {
                ReadyCheckType::Cmd(cmd.clone())
            } else if let Some(secs) = self.delay {
                ReadyCheckType::Delay(secs)
            } else {
                ReadyCheckType::Default
            };
            Some(create_ready_check_job(&daemon_id, &check_type))
        } else {
            None
        };

        // Start streaming logs for this daemon
        let (log_stop_tx, log_handle) = if let Some(ref job) = job {
            let (tx, handle) = stream_startup_logs(&daemon_id, job.clone());
            (Some(tx), Some(handle))
        } else {
            (None, None)
        };

        let result = ipc
            .run_adhoc(daemon_id.clone(), self.run.clone(), env::CWD.clone(), opts)
            .await;

        match result {
            Ok(result) => {
                // Stop log streaming and wait for the task to fully exit
                if let Some(tx) = &log_stop_tx {
                    let _ = tx.send(true);
                }
                if let Some(handle) = log_handle {
                    let _ = handle.await;
                }

                // Update progress job and stop display
                update_job_with_result(job.as_deref(), &daemon_id, &Ok(result.clone()));
                clx::progress::stop();
                clx::progress::clear_jobs();

                if !result.started && result.exit_code.is_none() {
                    warn!("Daemon {daemon_id} already running");
                }
                if result.exit_code.is_some() {
                    std::process::exit(1);
                }
            }
            Err(e) => {
                // Stop log streaming and wait for the task to fully exit
                if let Some(tx) = &log_stop_tx {
                    let _ = tx.send(true);
                }
                if let Some(handle) = log_handle {
                    let _ = handle.await;
                }

                update_job_with_result(job.as_deref(), &daemon_id, &Err(e));
                clx::progress::stop();
                clx::progress::clear_jobs();
                std::process::exit(1);
            }
        }

        Ok(())
    }
}
