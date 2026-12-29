use crate::Result;
use crate::budget::join;
use crate::budget::protocol::{Amount, Limit, Snapshot};
use crate::cli::json_output::print_json;
use crate::ipc::client::IpcClient;
use crate::resources::{
    ReservationInfo, ResourceRequest, ResourceSnapshot, budget_display, capacity_display,
    elapsed_display, unix_now,
};
use miette::IntoDiagnostic;

/// Show the resource budget and who holds or waits for it
#[derive(Debug, usage_rs::Args)]
#[usage(
    verbatim_doc_comment,
    long_about = "\
Show the resource budget and who holds or waits for it

Lists the supervisor's budget (`settings.supervisor.resources`), what is
reserved from it, the daemons and `pitchfork exec` commands holding
reservations, and those waiting in the order they will be admitted.
Times are how long each reservation has been held or waiting.

If this machine has a budget shared by all accounts (`pitchfork budget`), it
is shown as well. Other accounts' reservations appear without their names.

Example:

    pitchfork resources

Output:

    Budget: 14 cpu, 48.0 GB memory
    In use: 10 cpu, 8.0 GB memory
    Free: 4 cpu, 40.0 GB memory

    Holding:
      app/tests                       10 cpu, 8.0 GB memory  01:23:45
    Waiting:
      1. exec bun run test (pid 4242) 8 cpu                  01:12
    Queue: #1 needs 8 cpu, 4 available."
)]
pub struct Resources {
    /// Output in JSON format
    #[usage(long)]
    json: bool,
}

impl Resources {
    pub async fn run(&self) -> Result<()> {
        let ipc = IpcClient::connect(true).await?;
        let snapshot = ipc.get_resources().await?;
        let machine = tokio::task::spawn_blocking(join::snapshot)
            .await
            .into_diagnostic()?;
        if self.json {
            let (machine, machine_error) = match machine {
                Some(Ok(machine)) => (Some(machine), None),
                Some(Err(e)) => (None, Some(e.to_string())),
                None => (None, None),
            };
            return print_json(&Both {
                snapshot,
                machine,
                machine_error,
            });
        }
        print!("{}", render(&snapshot, unix_now()));
        match machine {
            Some(Ok(machine)) => print!("\n{}", render_machine(&machine, unix_now())),
            Some(Err(e)) => println!("\nMachine budget: {e}"),
            None => {}
        }
        Ok(())
    }
}

/// `--json`: the account's own budget, and next to it the machine's.
#[derive(serde::Serialize)]
struct Both {
    #[serde(flatten)]
    snapshot: ResourceSnapshot,
    #[serde(skip_serializing_if = "Option::is_none")]
    machine: Option<Snapshot>,
    #[serde(skip_serializing_if = "Option::is_none")]
    machine_error: Option<String>,
}

fn render_machine(s: &Snapshot, now: u64) -> String {
    let budget = |l: Limit| {
        budget_display(&crate::resources::Budget {
            cpu: l.cpu,
            memory: l.memory,
        })
    };
    let amount = |a: Amount| ResourceRequest::from(a).to_string();
    let mut out = format!(
        "Machine budget, shared by all accounts: {}\n",
        budget(s.budget)
    );
    out.push_str(&format!("In use: {}\n", amount(s.used)));
    if let Some(measured) = s.measured {
        out.push_str(&format!(
            "Measured, reserved or not: {}\n",
            amount(measured)
        ));
    }
    out.push_str(&format!(
        "One account may hold: {}\n",
        budget(s.account_limit)
    ));
    for (title, entries, numbered) in [
        ("Holding", &s.granted, false),
        ("Waiting", &s.waiting, true),
    ] {
        if entries.is_empty() {
            continue;
        }
        out.push_str(&format!("{title}:\n"));
        let rows: Vec<[String; 3]> = entries
            .iter()
            .enumerate()
            .map(|(i, e)| {
                let number = if numbered {
                    format!("{}. ", i + 1)
                } else {
                    String::new()
                };
                let what = match (&e.label, e.pid) {
                    (Some(label), Some(pid)) => format!(": {label} (pid {pid})"),
                    _ => String::new(),
                };
                [
                    format!("{number}{}{what}", e.account),
                    amount(e.amount),
                    elapsed_display(e.granted_at.unwrap_or(e.since), now),
                ]
            })
            .collect();
        let width = |column: usize| {
            rows.iter()
                .map(|r| r[column].chars().count())
                .max()
                .unwrap_or(0)
        };
        let (who, what) = (width(0), width(1));
        for [name, want, time] in &rows {
            out.push_str(&format!("  {name:<who$}  {want:<what$}  {time}\n"));
        }
    }
    out
}

fn render(s: &ResourceSnapshot, now: u64) -> String {
    let mut out = String::new();
    out.push_str(&format!("Budget: {}\n", budget_display(&s.budget)));
    if s.budget.is_unlimited() {
        out.push_str(
            "  (set settings.supervisor.resources.cpu or .memory to make reservations wait)\n",
        );
    }
    out.push_str(&format!("In use: {}\n", s.used));
    if !s.budget.is_unlimited() {
        out.push_str(&format!("{}\n", capacity_display(s)));
        out.push_str(&format!("{}\n", free_line(s)));
    }
    let rows = |label: &str, items: &[ReservationInfo], numbered: bool, out: &mut String| {
        if items.is_empty() {
            return;
        }
        out.push_str(&format!("{label}:\n"));
        let names: Vec<String> = items
            .iter()
            .enumerate()
            .map(|(i, r)| {
                if numbered {
                    format!("{}. {}", i + 1, r.holder)
                } else {
                    r.holder.to_string()
                }
            })
            .collect();
        let wants: Vec<String> = items.iter().map(|r| r.request.to_string()).collect();
        let name_w = names.iter().map(|n| n.len()).max().unwrap_or(0);
        let want_w = wants.iter().map(|w| w.len()).max().unwrap_or(0);
        for ((name, want), r) in names.iter().zip(&wants).zip(items) {
            out.push_str(&format!(
                "  {name:<name_w$}  {want:<want_w$}  {}\n",
                elapsed_display(r.duration_since(), now)
            ));
        }
    };
    if !s.granted.is_empty() || !s.queued.is_empty() {
        out.push('\n');
    }
    rows("Holding", &s.granted, false, &mut out);
    rows("Waiting", &s.queued, true, &mut out);
    if let Some(reason) = s.queue_reason() {
        out.push_str(&reason);
        out.push('\n');
    }
    out
}

fn free_line(s: &ResourceSnapshot) -> String {
    let mut parts = Vec::new();
    if let Some(cpu) = s.remaining_cpu() {
        parts.push(format!("{} cpu", crate::resources::format_cores(cpu)));
    }
    if let Some(memory) = s.remaining_memory() {
        parts.push(format!("{} memory", crate::resources::format_bytes(memory)));
    }
    format!("Free: {}", parts.join(", "))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::resources::{Budget, Holder, ResourceRequest};

    #[test]
    fn lists_holders_and_waiters_in_order() {
        let snapshot = ResourceSnapshot {
            budget: Budget {
                cpu: Some(14.0),
                memory: None,
            },
            used: ResourceRequest {
                cpu: 10.0,
                memory: 0,
            },
            granted: vec![ReservationInfo {
                lease: 1,
                holder: Holder::Daemon(
                    crate::daemon_id::DaemonId::try_new("app", "tests").unwrap(),
                ),
                request: ResourceRequest {
                    cpu: 10.0,
                    memory: 0,
                },
                since: 0,
                granted_at: Some(10),
            }],
            queued: vec![ReservationInfo {
                lease: 2,
                holder: Holder::Exec {
                    pid: 42,
                    label: "bun run test".to_string(),
                    name: None,
                },
                request: ResourceRequest {
                    cpu: 8.0,
                    memory: 0,
                },
                since: 10,
                granted_at: None,
            }],
        };
        let text = render(&snapshot, 82);
        assert!(
            text.starts_with("Budget: 14 cpu\nIn use: 10 cpu\nCPU 10/14\nFree: 4 cpu\n"),
            "{text}"
        );
        assert!(text.contains("Holding:\n  app/tests"), "{text}");
        assert!(
            text.contains("Waiting:\n  1. exec bun run test (pid 42)"),
            "{text}"
        );
        assert!(text.contains("01:12"), "{text}");
        assert!(!text.contains("01:22"), "{text}");
        assert!(
            text.contains("Queue: #1 needs 8 cpu, 4 available."),
            "{text}"
        );
    }

    #[test]
    fn named_exec_holders_show_the_name() {
        let snapshot = ResourceSnapshot {
            budget: Budget {
                cpu: Some(8.0),
                memory: None,
            },
            used: ResourceRequest {
                cpu: 8.0,
                memory: 0,
            },
            granted: vec![ReservationInfo {
                lease: 1,
                holder: Holder::Exec {
                    pid: 9,
                    label: "bun run test".to_string(),
                    name: Some("wt2/app-tests".to_string()),
                },
                request: ResourceRequest {
                    cpu: 8.0,
                    memory: 0,
                },
                since: 0,
                granted_at: Some(0),
            }],
            queued: vec![],
        };
        let text = render(&snapshot, 5);
        assert!(text.contains("wt2/app-tests (pid 9)"), "{text}");
        assert!(!text.contains("exec bun run test"), "{text}");
    }
}
