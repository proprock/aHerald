//! Runs a short system program with a deadline and a bound on what it prints.
//!
//! Used for AppleScript (`focus`, `terminal`) and the Keychain tool (`keychain`). Standard output
//! is collected into a zeroing buffer, because it can hold a credential; standard error is
//! discarded and the program reads nothing.
use crate::https::Wiped;
use std::{
    io::Read,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

/// A program that ended by itself before its deadline.
pub struct Finished {
    /// The exit status, or `None` when a signal ended it.
    pub code: Option<i32>,
    /// What it printed, at most the `max_output` bytes the caller allowed.
    pub stdout: Wiped<Vec<u8>>,
}

/// Runs `program` with `args`. `None` when it cannot be started or is still running at `limit`,
/// in which case it is killed and reaped.
pub fn run(program: &str, args: &[&str], limit: Duration, max_output: usize) -> Option<Finished> {
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let stdout = child.stdout.take()?;
    let reader = std::thread::spawn(move || {
        // Reserved up front so that growing the buffer leaves no copy of the output behind.
        let mut text = Wiped(Vec::with_capacity(max_output));
        let limit = u64::try_from(max_output).unwrap_or(u64::MAX);
        stdout
            .take(limit)
            .read_to_end(&mut text.0)
            .ok()
            .map(|_| text)
    });
    let deadline = Instant::now() + limit;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(5)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
        }
    };
    let stdout = reader.join().ok().flatten();
    Some(Finished {
        code: status?.code(),
        stdout: stdout?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_exit_status_and_bounded_output_come_back() {
        let limit = Duration::from_secs(5);
        let done = run("/bin/sh", &["-c", "printf abcdef; exit 3"], limit, 4).unwrap();
        assert_eq!(done.code, Some(3));
        assert_eq!(done.stdout.0, b"abcd");
        assert!(run("/nonexistent/program", &[], limit, 4).is_none());
        let started = Instant::now();
        assert!(run("/bin/sleep", &["30"], Duration::from_millis(100), 4).is_none());
        assert!(started.elapsed() < Duration::from_secs(5));
    }
}
