//! Runs the container program: Podman, else Docker.

use std::path::Path;
use std::time::Duration;

pub(crate) const NONE: &str = "there's no Podman or Docker on this computer. Install Podman (on Kubuntu: sudo apt install podman) and try again";

pub(crate) struct Program {
    /// The program and the words before its own (a stand-in in tests); None looks on the PATH.
    pub given: Option<Vec<String>>,
}

/// What a run gave back.
pub(crate) struct Ran {
    pub code: Option<i32>,
    pub out: Vec<u8>,
    pub err: String,
}

impl Ran {
    pub fn ok(&self) -> bool {
        self.code == Some(0)
    }

    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.out).trim().to_string()
    }

    pub fn why(&self) -> String {
        let err = self.err.trim();
        if err.is_empty() { format!("it stopped with code {}", self.code.map_or("?".into(), |c| c.to_string())) } else { last_lines(err, 6) }
    }
}

fn last_lines(text: &str, n: usize) -> String {
    let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    lines[lines.len().saturating_sub(n)..].join("\n")
}

fn name_of(words: &[String]) -> String {
    let program = words.last().map(String::as_str).unwrap_or_default();
    let base = Path::new(program).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    match base.as_str() {
        "podman" => "Podman".into(),
        "docker" => "Docker".into(),
        _ => base,
    }
}

/// Reads a child pipe in chunks, keeping at most the last `cap` bytes so runaway container output
/// cannot exhaust host memory while still preserving tail output and full screenshots.
async fn read_tail<R: tokio::io::AsyncRead + Unpin>(mut reader: R, cap: usize) -> Vec<u8> {
    use tokio::io::AsyncReadExt;
    let mut tail = Vec::new();
    let mut chunk = [0u8; 8192];
    while let Ok(n) = reader.read(&mut chunk).await {
        if n == 0 {
            break;
        }
        if n >= cap {
            tail.clear();
            tail.extend_from_slice(&chunk[n - cap..n]);
        } else {
            let overflow = (tail.len() + n).saturating_sub(cap);
            if overflow > 0 {
                tail.drain(..overflow);
            }
            tail.extend_from_slice(&chunk[..n]);
        }
    }
    tail
}

impl Program {
    fn words(&self) -> Option<Vec<String>> {
        if let Some(words) = &self.given {
            return Some(words.clone()).filter(|w| !w.is_empty());
        }
        let on_path = |name: &str| std::env::var_os("PATH").is_some_and(|path| std::env::split_paths(&path).any(|dir| dir.join(name).is_file()));
        ["podman", "docker"].into_iter().find(|n| on_path(n)).map(|n| vec![n.to_string()])
    }

    /// Its name for the person, when there is one.
    pub fn name(&self) -> Option<String> {
        self.words().map(|w| name_of(&w))
    }

    pub async fn run(&self, args: &[&str], wait: Duration) -> Result<Ran, String> {
        self.run_with(args, wait, &[], None).await
    }

    /// Runs it, and says what went wrong when it didn't work.
    pub async fn must(&self, args: &[&str], wait: Duration) -> Result<String, String> {
        let ran = self.run(args, wait).await?;
        if ran.ok() { Ok(ran.text()) } else { Err(ran.why()) }
    }

    /// Runs the container program with extra environment (for `exec -e NAME`, so a secret's value
    /// never shows in a command line) and, if given, something to write to its input.
    pub async fn run_with(&self, args: &[&str], wait: Duration, env: &[(String, String)], input: Option<&[u8]>) -> Result<Ran, String> {
        use tokio::io::AsyncWriteExt;
        const MAX_STDOUT: usize = 8 * 1024 * 1024;
        const MAX_STDERR: usize = 256 * 1024;
        let words = self.words().ok_or(NONE)?;
        let (program, leading) = words.split_first().ok_or("no container program")?;
        let mut command = tokio::process::Command::new(program);
        command.args(leading).args(args).envs(env.iter().map(|(k, v)| (k.as_str(), v.as_str()))).kill_on_drop(true);
        command.stdin(if input.is_some() { std::process::Stdio::piped() } else { std::process::Stdio::null() });
        command.stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped());
        let mut child = command.spawn().map_err(|e| format!("couldn't run {program}: {e}"))?;
        let stdin = child.stdin.take();
        let stdout = child.stdout.take().expect("stdout is piped");
        let stderr = child.stderr.take().expect("stderr is piped");
        let work = async {
            let write_in = async move {
                if let (Some(bytes), Some(mut pipe)) = (input, stdin) {
                    let _ = pipe.write_all(bytes).await;
                    let _ = pipe.shutdown().await;
                }
            };
            let ((), out, err, status) = tokio::join!(write_in, read_tail(stdout, MAX_STDOUT), read_tail(stderr, MAX_STDERR), child.wait());
            let status = status.map_err(|e| format!("couldn't run {program}: {e}"))?;
            Ok::<_, String>(Ran { code: status.code(), out, err: String::from_utf8_lossy(&err).into_owned() })
        };
        tokio::time::timeout(wait, work).await.map_err(|_| format!("{} took too long", name_of(&words)))?
    }
}
