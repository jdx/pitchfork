use crate::Result;

/// Share one CPU and memory budget between all accounts on this machine
#[derive(Debug, usage_rs::Args)]
#[usage(
    verbatim_doc_comment,
    long_about = "\
Share one CPU and memory budget between all accounts on this machine

`settings.supervisor.resources` is the budget of one account. This one belongs
to the machine: a small service keeps the reservations of every account, and
`pitchfork exec` and daemons with `resources` wait until their share of it is
free, whichever account they run in.

An administrator installs the service once. Until then nothing changes, and
if it stops, work goes on with each account's own budget. Linux with systemd
and macOS are supported.

`pitchfork resources` shows the budget and who holds it.

Examples:

    sudo pitchfork budget enable --cpu 48 --memory 200GB
                                  Install the service, or change its budget
    sudo pitchfork budget enable  Update the service after upgrading pitchfork
    sudo pitchfork budget disable Remove the service and its settings"
)]
pub struct Budget {
    #[usage(subcommand)]
    command: BudgetCommands,
}

#[derive(Debug, usage_rs::Subcommands)]
enum BudgetCommands {
    Enable(Enable),
    Disable(Disable),
    #[usage(hide)]
    Serve(Serve),
}

/// Install the machine's budget service, or update it
#[derive(Debug, usage_rs::Args)]
#[usage(
    verbatim_doc_comment,
    long_about = "\
Install the machine's budget service, or update it

Creates the account `_pitchfork` for the service, installs a copy of this
pitchfork that only root can replace, writes `/etc/pitchfork/budget.toml`, and
starts the service with systemd or launchd now and at every boot.

Running it again changes only the settings given and installs this version of
pitchfork. Reservations are kept.

Examples:

    sudo pitchfork budget enable --cpu 48 --memory 200GB
    sudo pitchfork budget enable --group builders
                                  Let only members of one group take part"
)]
pub struct Enable {
    /// CPU cores to share (e.g. 48)
    #[usage(long)]
    cpu: Option<f64>,
    /// Memory to share (e.g. 200GB)
    #[usage(long)]
    memory: Option<String>,
    /// Percent of each resource that one account may hold (default: 75)
    #[usage(long)]
    account_share: Option<u8>,
    /// Let only members of this group take part; "" lets every account
    #[usage(long)]
    group: Option<String>,
}

/// Remove the machine's budget service and its settings
#[derive(Debug, usage_rs::Args)]
pub struct Disable {}

/// Run the machine's budget service
#[derive(Debug, usage_rs::Args)]
pub struct Serve {}

#[cfg(any(target_os = "linux", target_os = "macos"))]
impl Budget {
    pub async fn run(&self) -> Result<()> {
        use crate::budget::{config::Paths, install, server};
        use miette::IntoDiagnostic;
        match &self.command {
            BudgetCommands::Enable(enable) => {
                let changes = install::Changes {
                    cpu: enable.cpu,
                    memory: enable.memory.clone(),
                    account_share: enable.account_share,
                    group: enable.group.clone(),
                };
                tokio::task::spawn_blocking(move || install::enable(&changes))
                    .await
                    .into_diagnostic()??;
                println!("The machine's budget service is running.");
                println!("It applies to pitchfork in every account that may use it.");
            }
            BudgetCommands::Disable(_) => {
                let removed = tokio::task::spawn_blocking(install::disable)
                    .await
                    .into_diagnostic()??;
                if removed {
                    println!("Removed the machine's budget service and its settings.");
                } else {
                    println!("The machine's budget service is not installed.");
                }
            }
            BudgetCommands::Serve(_) => server::serve(Paths::locate()).await?,
        }
        Ok(())
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
impl Budget {
    pub async fn run(&self) -> Result<()> {
        miette::bail!("a budget shared by all accounts is not supported on this platform");
    }
}
