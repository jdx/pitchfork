use crate::daemon_id::DaemonId;
use crate::ipc::client::IpcClient;
use crate::pitchfork_toml::PitchforkTomlAuto;
use crate::state_file::StateFile;
use crate::trust::Gate;
use crate::{Result, env};
use duct::cmd;
use itertools::Itertools;
use miette::IntoDiagnostic;
use std::collections::HashSet;

#[derive(Debug, usage_rs::Args)]
#[usage(verbatim_doc_comment)]
pub struct Cd {
    #[usage(long)]
    shell_pid: u32,
}

impl Cd {
    pub async fn run(&self) -> Result<()> {
        let mut gate = Gate::for_dir(&env::CWD);
        let previous = StateFile::read(&*env::PITCHFORK_STATE_FILE)
            .ok()
            .and_then(|state| state.shell_dirs.get(&self.shell_pid.to_string()).cloned());
        let already_warned = !gate.is_open()
            && previous
                .as_deref()
                .is_some_and(|previous| gate.warned_in(previous));
        gate.apply();
        // Without a directory to use, a supervisor started here would take its
        // settings from the untrusted project.
        if let Ok(ipc) = IpcClient::connect(gate.base.is_some()).await {
            ipc.update_shell_dir(self.shell_pid, env::CWD.clone())
                .await?;

            let pt = gate.config()?;
            if !already_warned {
                gate.warn_if_withheld(&env::CWD, &pt);
            }
            let to_start = pt
                .daemons
                .iter()
                .filter(|(_id, d)| d.auto.contains(&PitchforkTomlAuto::Start))
                .map(|(id, _d)| id.clone())
                .collect_vec();
            if to_start.is_empty() {
                return Ok(());
            }
            let active_daemons: HashSet<DaemonId> = ipc
                .active_daemons()
                .await?
                .into_iter()
                .map(|d| d.id)
                .collect();
            // `--on-directory-enter` also drops a completed task reached as a
            // dependency; this only avoids spawning `start` at all when every
            // requested daemon is already settled. Config decides what counts
            // as a oneshot, since a daemon that used to be one keeps a stale
            // flag in state until its next run.
            let completed = crate::daemon_list::completed_oneshots();
            let stopped = to_start
                .into_iter()
                .filter(|id| {
                    let settled = completed.contains(id)
                        && pt.daemons.get(id).is_some_and(|d| d.is_oneshot());
                    !active_daemons.contains(id) && !settled
                })
                .collect_vec();
            let ids = if stopped.is_empty() {
                stopped
            } else {
                let startable = tokio::task::spawn_blocking(move || gate.startable(stopped))
                    .await
                    .into_diagnostic()??;
                // The previous directory asked for the same daemon, and said why
                // it did not start.
                let before = previous.as_deref().map(Gate::for_dir);
                startable
                    .warn_if_held_back(|id| !before.as_ref().is_some_and(|gate| gate.asks_for(id)));
                startable.ids
            };
            if !ids.is_empty() {
                let mut args = vec![
                    "start".into(),
                    "--on-directory-enter".into(),
                    "--shell-pid".into(),
                    self.shell_pid.to_string(),
                ];
                args.extend(ids.iter().map(DaemonId::qualified));
                // `start` applies the gate itself. It has to run where the
                // shell is, since PITCHFORK_CONFIG is relative to that.
                cmd(&*env::PITCHFORK_BIN, args)
                    .dir(&*env::CWD)
                    .run()
                    .into_diagnostic()?;
            }
            super::drain_notifications(&ipc).await;
        } else {
            debug!("No daemon running");
        }
        Ok(())
    }
}
