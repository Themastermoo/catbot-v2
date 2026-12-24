//! Deterministic, argv-only external command execution.
//!
//! Every backend in this crate talks to the outside world exclusively through
//! [`CommandRunner`], which receives a program name plus a list of raw argv
//! strings. There is deliberately no shell entry point: untrusted text (e.g.
//! `DriveAction::TypeText`) always travels as one opaque argv element, so shell
//! metacharacters such as `$(..)`, `;`, `|`, backticks or quotes are inert.

use std::io::{self, Read};
use std::process::{Command, Stdio};
use std::sync::{Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

/// Captured result of one external command.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CommandOutput {
    /// Process exit code (`None` when killed by a signal or by the timeout).
    pub exit_code: Option<i32>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    /// `true` when [`SystemCommandRunner`] killed the process after its timeout.
    pub timed_out: bool,
}

impl CommandOutput {
    /// Successful (exit 0) output with the given stdout.
    pub fn ok(stdout: impl Into<Vec<u8>>) -> Self {
        Self {
            exit_code: Some(0),
            stdout: stdout.into(),
            stderr: Vec::new(),
            timed_out: false,
        }
    }

    /// Failed output with the given exit code and stderr.
    pub fn failed(exit_code: i32, stderr: impl Into<Vec<u8>>) -> Self {
        Self {
            exit_code: Some(exit_code),
            stdout: Vec::new(),
            stderr: stderr.into(),
            timed_out: false,
        }
    }

    pub fn success(&self) -> bool {
        !self.timed_out && self.exit_code == Some(0)
    }

    pub fn stdout_text(&self) -> String {
        String::from_utf8_lossy(&self.stdout).into_owned()
    }

    pub fn stderr_text(&self) -> String {
        String::from_utf8_lossy(&self.stderr).into_owned()
    }

    /// Short human-readable failure summary (stderr, else exit status).
    pub fn failure_summary(&self) -> String {
        if self.timed_out {
            return "timed out".into();
        }
        let err = self.stderr_text();
        let err = err.trim();
        if !err.is_empty() {
            return truncate(err, 300);
        }
        match self.exit_code {
            Some(c) => format!("exit code {c}"),
            None => "terminated by signal".into(),
        }
    }
}

pub(crate) fn truncate(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        s.to_string()
    } else {
        let mut out: String = s.chars().take(max_chars).collect();
        out.push('…');
        out
    }
}

/// Narrow, injectable process-execution seam (argv only — never a shell string).
pub trait CommandRunner: Send + Sync {
    /// Runs `program` with exactly `args` as argv (no shell, no interpolation).
    ///
    /// Returns `Err` only when the process could not be spawned at all
    /// (e.g. [`io::ErrorKind::NotFound`] when the binary is not installed).
    fn run(&self, program: &str, args: &[String]) -> io::Result<CommandOutput>;
}

/// Real host runner: `std::process::Command` with null stdin, piped output, and a hard timeout.
#[derive(Debug, Clone)]
pub struct SystemCommandRunner {
    timeout: Duration,
}

impl Default for SystemCommandRunner {
    fn default() -> Self {
        Self::new(Duration::from_secs(15))
    }
}

impl SystemCommandRunner {
    pub fn new(timeout: Duration) -> Self {
        Self {
            timeout: timeout.max(Duration::from_millis(10)),
        }
    }

    pub fn timeout(&self) -> Duration {
        self.timeout
    }
}

fn spawn_reader<R: Read + Send + 'static>(mut pipe: R) -> mpsc::Receiver<Vec<u8>> {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = pipe.read_to_end(&mut buf);
        let _ = tx.send(buf);
    });
    rx
}

impl CommandRunner for SystemCommandRunner {
    fn run(&self, program: &str, args: &[String]) -> io::Result<CommandOutput> {
        let mut child = Command::new(program)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;

        let stdout_rx = child.stdout.take().map(spawn_reader);
        let stderr_rx = child.stderr.take().map(spawn_reader);

        let deadline = Instant::now() + self.timeout;
        let mut timed_out = false;
        let status = loop {
            if let Some(status) = child.try_wait()? {
                break Some(status);
            }
            if Instant::now() >= deadline {
                timed_out = true;
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
            thread::sleep(Duration::from_millis(5));
        };

        // Grandchildren could keep a pipe open after the direct child exits; never block forever.
        let collect = |rx: Option<mpsc::Receiver<Vec<u8>>>| {
            rx.and_then(|r| r.recv_timeout(Duration::from_secs(2)).ok())
                .unwrap_or_default()
        };
        Ok(CommandOutput {
            exit_code: status.and_then(|s| s.code()),
            stdout: collect(stdout_rx),
            stderr: collect(stderr_rx),
            timed_out,
        })
    }
}

/// One command observed by [`MockCommandRunner`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordedCommand {
    pub program: String,
    pub args: Vec<String>,
}

impl RecordedCommand {
    /// `true` when `needle` appears as a contiguous run of argv elements.
    pub fn has_args(&self, needle: &[&str]) -> bool {
        if needle.is_empty() {
            return true;
        }
        self.args
            .windows(needle.len())
            .any(|w| w.iter().zip(needle).all(|(a, b)| a == b))
    }

    pub fn has_arg(&self, needle: &str) -> bool {
        self.args.iter().any(|a| a == needle)
    }
}

type Responder = dyn Fn(&RecordedCommand) -> io::Result<CommandOutput> + Send + Sync;

/// Deterministic scripted runner for unit tests: records every argv and answers via a closure.
pub struct MockCommandRunner {
    calls: Mutex<Vec<RecordedCommand>>,
    responder: Box<Responder>,
}

impl MockCommandRunner {
    pub fn new<F>(responder: F) -> Self
    where
        F: Fn(&RecordedCommand) -> io::Result<CommandOutput> + Send + Sync + 'static,
    {
        Self {
            calls: Mutex::new(Vec::new()),
            responder: Box::new(responder),
        }
    }

    /// Runner where every command succeeds with empty stdout.
    pub fn always_ok() -> Self {
        Self::new(|_| Ok(CommandOutput::ok(Vec::new())))
    }

    /// Runner where every program is "not installed".
    pub fn not_installed() -> Self {
        Self::new(|cmd| {
            Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("{} not found", cmd.program),
            ))
        })
    }

    pub fn calls(&self) -> Vec<RecordedCommand> {
        self.calls.lock().unwrap().clone()
    }

    pub fn clear(&self) {
        self.calls.lock().unwrap().clear();
    }
}

impl CommandRunner for MockCommandRunner {
    fn run(&self, program: &str, args: &[String]) -> io::Result<CommandOutput> {
        let rec = RecordedCommand {
            program: program.to_string(),
            args: args.to_vec(),
        };
        self.calls.lock().unwrap().push(rec.clone());
        (self.responder)(&rec)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn system_runner_passes_shell_metacharacters_as_inert_argv() {
        let runner = SystemCommandRunner::new(Duration::from_secs(5));
        let hostile = "$(touch /tmp/catbot-pwned); `id` | rm -rf / && echo \"x\" 'y'".to_string();
        let out = runner
            .run("printf", &["%s".to_string(), hostile.clone()])
            .unwrap();
        assert!(out.success());
        assert_eq!(out.stdout_text(), hostile);
    }

    #[test]
    fn system_runner_reports_missing_binary_and_timeout() {
        let runner = SystemCommandRunner::new(Duration::from_millis(200));
        let err = runner
            .run("catbot-definitely-not-installed-binary", &[])
            .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::NotFound);

        let out = runner.run("sleep", &["5".to_string()]).unwrap();
        assert!(out.timed_out);
        assert!(!out.success());
        assert_eq!(out.failure_summary(), "timed out");
    }

    #[test]
    fn mock_runner_records_argv() {
        let mock = MockCommandRunner::always_ok();
        mock.run("docker", &["exec".into(), "box".into()]).unwrap();
        let calls = mock.calls();
        assert_eq!(calls.len(), 1);
        assert!(calls[0].has_args(&["exec", "box"]));
        assert!(!calls[0].has_arg("sh"));
    }
}
