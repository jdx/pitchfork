//! What a readiness command probe last did, for the messages that name it.
//!
//! A `ready_cmd` that cannot succeed (a program that is not installed, a wrong
//! flag, a refused password) looks exactly like a slow start unless its exit
//! status and output reach the user.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::process::ExitStatus;

/// How much of the end of a probe's output is read back.
const TAIL_BYTES: u64 = 4096;
/// How many of its last non-blank lines are quoted.
const TAIL_LINES: usize = 3;
/// The longest quotation, so one long line cannot bury the message.
const TAIL_CHARS: usize = 400;

pub(crate) enum ProbeOutcome {
    Exited(ExitStatus),
    /// It could not be started or waited for.
    Failed(String),
    Running,
}

pub(crate) fn describe_attempt(outcome: &ProbeOutcome, output: Option<&File>) -> String {
    let outcome = match outcome {
        ProbeOutcome::Exited(status) => status.to_string(),
        ProbeOutcome::Failed(error) => error.clone(),
        ProbeOutcome::Running => "still running".to_string(),
    };
    match output.and_then(output_tail) {
        Some(tail) => format!("{outcome}: {tail}"),
        None => outcome,
    }
}

/// The last lines a probe wrote, on one line.
fn output_tail(mut file: &File) -> Option<String> {
    let len = file.metadata().ok()?.len();
    file.seek(SeekFrom::Start(len.saturating_sub(TAIL_BYTES)))
        .ok()?;
    let mut bytes = Vec::new();
    file.take(TAIL_BYTES).read_to_end(&mut bytes).ok()?;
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn written(text: &str) -> File {
        let mut file = tempfile::tempfile().unwrap();
        file.write_all(text.as_bytes()).unwrap();
        file
    }

    #[test]
    fn quotes_the_last_lines_of_output() {
        let file = written("one\ntwo\n\nthree\r\n\u{1b}[31mfour\u{1b}[0m\n\n");
        assert_eq!(output_tail(&file).as_deref(), Some("two / three / four"));
    }

    #[test]
    fn bounds_a_long_line_and_keeps_its_end() {
        let file = written(&format!("{}the end", "x".repeat(10_000)));
        let tail = output_tail(&file).unwrap();
        assert_eq!(tail.chars().count(), TAIL_CHARS + 3);
        assert!(tail.starts_with("...x"));
        assert!(tail.ends_with("the end"));
    }

    #[test]
    fn says_only_what_happened_when_nothing_was_written() {
        let file = written("\n  \n");
        assert_eq!(
            describe_attempt(&ProbeOutcome::Running, Some(&file)),
            "still running"
        );
    }
}
