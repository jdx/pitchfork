//! What a readiness command probe last did, for the messages that name it.
//!
//! A `ready_cmd` that cannot succeed (a program that is not installed, a wrong
//! flag, a refused password) looks exactly like a slow start unless its exit
//! status and output reach the user.

use std::collections::VecDeque;
use std::process::ExitStatus;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::sync::{Semaphore, SemaphorePermit, oneshot};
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
/// How many probes' pipes may be open at once, counting those that processes left
/// behind still hold. Past this, new probes are not captured, so the supervisor
/// does not run out of file descriptors.
const MAX_CAPTURES: usize = 64;

static CAPTURES: Semaphore = Semaphore::const_new(MAX_CAPTURES);

/// The end of what a probe wrote. It stays in memory and bounded however much
/// the probe, or anything it leaves behind, writes.
#[derive(Clone, Default)]
pub(crate) struct OutputTail(Arc<Mutex<VecDeque<u8>>>);

impl OutputTail {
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

/// Room to capture one probe's output, taken before the probe is started.
pub(crate) struct Capture(SemaphorePermit<'static>);

impl Capture {
    /// `None` when too many probes' pipes are already open.
    pub(crate) fn reserve() -> Option<Self> {
        Self::reserve_from(&CAPTURES)
    }

    fn reserve_from(slots: &'static Semaphore) -> Option<Self> {
        slots.try_acquire().ok().map(Self)
    }

    /// Read the child's piped stdout and stderr until both close, which is also
    /// how long the room stays taken.
    pub(crate) fn drain(self, child: &mut tokio::process::Child) -> (OutputTail, JoinHandle<()>) {
        let tail = OutputTail::default();
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        let reader = tail.clone();
        let drain = tokio::spawn(async move {
            tokio::join!(read_into(stdout, &reader), read_into(stderr, &reader));
            drop(self.0);
        });
        (tail, drain)
    }
}

async fn read_into(pipe: Option<impl AsyncRead + Unpin>, tail: &OutputTail) {
    let Some(mut pipe) = pipe else { return };
    let mut buffer = [0; 1024];
    while let Ok(read @ 1..) = pipe.read(&mut buffer).await {
        tail.push(&buffer[..read]);
    }
}

/// Send an exited probe's status. A failure waits for the rest of what the probe
/// wrote, which is about to be quoted. A success is sent at once: nothing quotes
/// it, and holding it back could carry it past the check's deadline.
pub(crate) async fn report_exit(
    status: std::io::Result<ExitStatus>,
    drain: Option<JoinHandle<()>>,
    result_tx: oneshot::Sender<std::io::Result<ExitStatus>>,
) {
    let Some(drain) = drain else {
        let _ = result_tx.send(status);
        return;
    };
    if status.as_ref().is_ok_and(ExitStatus::success) {
        let _ = result_tx.send(status);
        finish_drain(drain).await;
    } else {
        finish_drain(drain).await;
        let _ = result_tx.send(status);
    }
}

/// Wait for the rest of an exited probe's output. Giving up leaves the reader
/// running: pipes that a process the probe left behind still holds go on being
/// read, so that process is neither blocked nor broken by writing to them.
async fn finish_drain(drain: JoinHandle<()>) {
    let _ = tokio::time::timeout(DRAIN_GRACE, drain).await;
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

    /// With a process still holding the pipes, a success must not wait for them:
    /// the clock is paused, so any wait would leave nothing received.
    #[cfg(unix)]
    #[tokio::test(start_paused = true)]
    async fn only_a_failure_waits_for_the_rest_of_the_output() {
        use std::os::unix::process::ExitStatusExt;
        for (raw, sent_at_once) in [(0, true), (1 << 8, false)] {
            let drain = tokio::spawn(std::future::pending::<()>());
            let (tx, mut rx) = oneshot::channel();
            tokio::spawn(report_exit(Ok(ExitStatus::from_raw(raw)), Some(drain), tx));
            tokio::task::yield_now().await;
            assert_eq!(rx.try_recv().is_ok(), sent_at_once, "status {raw}");
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_capture_keeps_its_room_until_the_pipes_close() {
        static ONE: Semaphore = Semaphore::const_new(1);
        let capture = Capture::reserve_from(&ONE).unwrap();
        // The shell exits at once, leaving a process that holds its output
        // until the test closes its input.
        let mut child = tokio::process::Command::new("sh")
            .args(["-c", "exec 3<&0; (read -r line <&3) & echo kept"])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        // Taken first: waiting for the child would close it.
        let release = child.stdin.take().unwrap();
        let (tail, drain) = capture.drain(&mut child);
        child.wait().await.unwrap();
        assert!(Capture::reserve_from(&ONE).is_none());
        drop(release);
        drain.await.unwrap();
        assert!(Capture::reserve_from(&ONE).is_some());
        assert_eq!(tail.quote().as_deref(), Some("kept"));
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
