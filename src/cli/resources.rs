use crate::Result;
use crate::cli::json_output::print_json;
use crate::ipc::client::IpcClient;
use crate::resources::{ReservationInfo, ResourceSnapshot, budget_display};

/// Show the resource budget and who holds or waits for it
#[derive(Debug, usage_rs::Args)]
#[usage(
    verbatim_doc_comment,
    long_about = "\
Show the resource budget and who holds or waits for it

Lists the supervisor's budget (`settings.supervisor.resources`), what is
reserved from it, the daemons and `pitchfork exec` commands holding
reservations, and those waiting in the order they will be admitted.

Example:

    pitchfork resources

Output:

    Budget: 14 cpu, 48.0 GB memory
    In use: 10 cpu, 8.0 GB memory

    Holding:
      app/tests                       10 cpu, 8.0 GB memory  since 14:02:11
    Waiting:
      1. exec bun run test (pid 4242) 8 cpu                  since 14:03:40"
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
        if self.json {
            return print_json(&snapshot);
        }
        print!("{}", render(&snapshot));
        Ok(())
    }
}

fn render(s: &ResourceSnapshot) -> String {
    let mut out = String::new();
    out.push_str(&format!("Budget: {}\n", budget_display(&s.budget)));
    if s.budget.is_unlimited() {
        out.push_str(
            "  (set settings.supervisor.resources.cpu or .memory to make reservations wait)\n",
        );
    }
    out.push_str(&format!("In use: {}\n", s.used));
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
                "  {name:<name_w$}  {want:<want_w$}  since {}\n",
                since(r.since)
            ));
        }
    };
    if !s.granted.is_empty() || !s.queued.is_empty() {
        out.push('\n');
    }
    rows("Holding", &s.granted, false, &mut out);
    rows("Waiting", &s.queued, true, &mut out);
    out
}

fn since(epoch_secs: u64) -> String {
    use chrono::TimeZone;
    chrono::Local
        .timestamp_opt(epoch_secs as i64, 0)
        .single()
        .map(|t| t.format("%H:%M:%S").to_string())
        .unwrap_or_else(|| "?".to_string())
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
            }],
            queued: vec![ReservationInfo {
                lease: 2,
                holder: Holder::Exec {
                    pid: 42,
                    label: "bun run test".to_string(),
                },
                request: ResourceRequest {
                    cpu: 8.0,
                    memory: 0,
                },
                since: 0,
            }],
        };
        let text = render(&snapshot);
        assert!(
            text.starts_with("Budget: 14 cpu\nIn use: 10 cpu\n"),
            "{text}"
        );
        assert!(text.contains("Holding:\n  app/tests"), "{text}");
        assert!(
            text.contains("Waiting:\n  1. exec bun run test (pid 42)"),
            "{text}"
        );
    }
}
