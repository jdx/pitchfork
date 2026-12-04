//! What a readiness command probe last did, for the messages that name it.
//!
//! A `ready_cmd` that cannot succeed (a program that is not installed, a wrong
//! flag, a refused password) looks exactly like a slow start unless its exit
//! status and output reach the user.

use std::collections::VecDeque;
use std::process::ExitStatus;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::task::JoinHandle;

/// How much of the end of a probe's output is kept.
const TAIL_BYTES: usize = 4096;
/// How many of its last non-blank lines are quoted.
const TAIL_LINES: usize = 3;
/// The longest quotation, so one long line cannot bury the message.
const TAIL_CHARS: usize = 400;
/// How long an exited probe's output is waited for: a process it left behind can
/// hold the pipes open.
const DRAIN_GRACE: Duration = Duration::from_millis(100);
/// How many probes may have pipes still held open by processes they left behind.
/// Past this, new probes are not captured, so the supervisor does not run out of
/// file descriptors.
const MAX_HELD_OPEN: usize = 32;

static HELD_OPEN: AtomicUsize = AtomicUsize::new(0);

/// The end of what a probe wrote. It stays in memory and bounded however much
/// the probe, or anything it leaves behind, writes.
#[derive(Clone, Default)]
pub(crate) struct OutputTail(Arc<Mutex<VecDeque<u8>>>);

impl OutputTail {
    /// A tail for a new probe, unless too many earlier ones are still open.
    pub(crate) fn for_new_probe() -> Option<Self> {
        (HELD_OPEN.load(Ordering::Relaxed) < MAX_HELD_OPEN).then(Self::default)
    }

    fn push(&self, bytes: &[u8]) {
        let mut tail = self.0.lock().unwrap_or_else(|e| e.into_inner());
        tail.extend(bytes);
        let excess = tail.len().saturating_sub(TAIL_BYTES);
        tail.drain(..excess);
    }

    /// The last lines written, on one line.
    fn quote(&self) -> Option<String> {
        let bytes: Vec<u8> = {
            let tail = self.0.lock().unwrap_or_else(|e| e.into_inner());
            tail.iter().copied().collect()
        };
        let text = String::from_utf8_lossy(&bytes);
        let text = console::strip_ansi_codes(&text);
        let mut lines: Vec<String> = text
            .lines()
            .rev()
            .map(|line| {
                line.replace(|c: char| c.is_control(), " ")
                    .trim()
                    .to_string()
            })
            .filter(|line| !line.is_empty())
            .take(TAIL_LINES)
            .collect();
        lines.reverse();
        let joined = lines.join(" / ");
        let excess = joined.chars().count().saturating_sub(TAIL_CHARS);
        match excess {
            _ if joined.is_empty() => None,
            0 => Some(joined),
            _ => Some(format!(
                "...{}",
                joined.chars().skip(excess).collect::<String>()
            )),
        }
    }
}

/// Read the child's piped stdout and stderr into `tail` until both close.
pub(crate) fn drain_output(child: &mut tokio::process::Child, tail: OutputTail) -> JoinHandle<()> {
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    tokio::spawn(async move {
        tokio::join!(read_into(stdout, &tail), read_into(stderr, &tail));
    })
}

async fn read_into(pipe: Option<impl AsyncRead + Unpin>, tail: &OutputTail) {
    let Some(mut pipe) = pipe else { return };
    let mut buffer = [0; 1024];
    while let Ok(read @ 1..) = pipe.read(&mut buffer).await {
        tail.push(&buffer[..read]);
    }
}

/// Wait for the rest of an exited probe's output. Pipes that a process it left
/// behind still holds go on being read, so that process is neither blocked nor
/// broken by writing to them.
pub(crate) async fn finish_drain(mut drain: JoinHandle<()>) {
    if tokio::time::timeout(DRAIN_GRACE, &mut drain).await.is_err() {
        HELD_OPEN.fetch_add(1, Ordering::Relaxed);
        tokio::spawn(async move {
            let _ = drain.await;
            HELD_OPEN.fetch_sub(1, Ordering::Relaxed);
        });
    }
}

pub(crate) enum ProbeOutcome {
    Exited(ExitStatus),
    /// It could not be started or waited for.
    Failed(String),
    Running,
}

pub(crate) fn describe_attempt(outcome: &ProbeOutcome, output: Option<&OutputTail>) -> String {
    let outcome = match outcome {
        ProbeOutcome::Exited(status) => status.to_string(),
        ProbeOutcome::Failed(error) => error.clone(),
        ProbeOutcome::Running => "still running".to_string(),
    };
    match output.and_then(OutputTail::quote) {
        Some(tail) => format!("{outcome}: {tail}"),
        None => outcome,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn written(text: &str) -> OutputTail {
        let tail = OutputTail::default();
        tail.push(text.as_bytes());
        tail
    }

    #[test]
    fn quotes_the_last_lines_of_output() {
        let tail = written("one\ntwo\n\nthree\r\n\u{1b}[31mfour\u{1b}[0m\n\n");
        assert_eq!(tail.quote().as_deref(), Some("two / three / four"));
    }

    #[test]
    fn keeps_and_quotes_only_the_end_of_long_output() {
        let tail = written(&"x".repeat(10_000));
        tail.push(b"the end");
        assert_eq!(tail.0.lock().unwrap().len(), TAIL_BYTES);
        let quote = tail.quote().unwrap();
        assert_eq!(quote.chars().count(), TAIL_CHARS + 3);
        assert!(quote.starts_with("...x"));
        assert!(quote.ends_with("the end"));
    }

    #[test]
    fn says_only_what_happened_when_nothing_was_written() {
        let tail = written("\n  \n");
        assert_eq!(
            describe_attempt(&ProbeOutcome::Running, Some(&tail)),
            "still running"
        );
    }
}
