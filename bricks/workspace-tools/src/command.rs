//! Running a bot's command: a time limit, a cap on what it prints, and nothing left running.
//! Also what "Always allow" on a command means.

use std::path::{Path, PathBuf};
use std::time::Duration;

use approval_port::{ASK_EACH_TIME, KIND_JOIN};

use crate::reading::MOST_TEXT;

/// Optional command wrapper injected by the host (e.g. `command-sandbox`).
#[derive(Debug, Clone)]
pub struct WrappedCommand {
    pub program: String,
    pub args: Vec<String>,
}

/// Optional host-provided command sandbox hook (`workspace-tools` never depends on a sandbox brick).
pub trait CommandSandboxHook: Send + Sync {
    fn wrap(
        &self,
        bot_id: &str,
        cwd: &Path,
        command: &str,
        rw_dirs: &[PathBuf],
        ro_dirs: &[PathBuf],
    ) -> Result<Option<WrappedCommand>, String>;
}

pub(crate) const COMMAND_TIME: Duration = Duration::from_secs(120);

/// Programs whose first word is a subcommand that changes what they do.
const WITH_SUBCOMMANDS: &[&str] = &[
    "cargo", "git", "gh", "npm", "npx", "pnpm", "yarn", "bun", "deno", "docker", "podman", "kubectl", "go", "pip", "pip3", "uv",
    "apt", "apt-get", "dnf", "pacman", "snap", "flatpak", "brew", "systemctl", "rustup", "dx", "make", "just", "dotnet", "gradle", "flutter",
];

/// Programs that run whatever comes after them. A rule for one would allow everything.
const RUNS_OTHERS: &[&str] = &[
    "sudo", "doas", "su", "env", "xargs", "sh", "bash", "zsh", "dash", "fish", "eval", "exec", "source", ".", "command", "builtin",
    "timeout", "nohup", "nice", "ionice", "setsid", "stdbuf", "ssh", "watch", "parallel", "time", "pwsh", "powershell", "cmd",
];

/// The action kinds of a command line, one for each program in it (`command:cargo test`). A line
/// that could hide another command, or that writes to a file, is asked about each time.
pub fn command_kind(command: &str) -> String {
    let each_time = || format!("command{ASK_EACH_TIME}");
    let Some(pieces) = pieces(command) else { return each_time() };
    let mut kinds: Vec<String> = Vec::new();
    for piece in pieces {
        let Some(family) = family(&piece) else { return each_time() };
        let kind = format!("command:{family}");
        if !kinds.contains(&kind) {
            kinds.push(kind);
        }
    }
    if kinds.is_empty() { each_time() } else { kinds.join(KIND_JOIN) }
}

/// The commands of a line. None when it holds something that can run or write more than it shows:
/// `$(…)`, backticks, `<(…)`, brackets, or output sent to a file.
fn pieces(command: &str) -> Option<Vec<String>> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut chars = command.chars().peekable();
    let (mut single, mut double) = (false, false);
    while let Some(c) = chars.next() {
        if !single && (c == '`' || c == '\\' || (c == '$' && matches!(chars.peek(), Some('(')))) {
            return None;
        }
        if single || double {
            match c {
                '\'' if single => single = false,
                '"' if double => double = false,
                _ => {}
            }
            current.push(c);
            continue;
        }
        match c {
            '\'' => single = true,
            '"' => double = true,
            '(' | ')' | '{' | '}' => return None,
            '>' => {
                // "2>&1" and "> /dev/null" write nothing.
                let rest: String = chars.clone().collect();
                let rest = rest.trim_start_matches('>').trim_start();
                let harmless = rest.starts_with("&1") || rest.starts_with("&2") || rest.split([' ', ';', '|', '&', '\n']).next() == Some("/dev/null");
                if !harmless {
                    return None;
                }
                if rest.starts_with('&') {
                    while chars.next_if(|c| *c != '&').is_some() {}
                    chars.next();
                    chars.next();
                    current.push(' ');
                    continue;
                }
            }
            '&' | '|' | ';' | '\n' => {
                out.push(std::mem::take(&mut current));
                continue;
            }
            _ => {}
        }
        current.push(c);
    }
    if single || double {
        return None;
    }
    out.push(current);
    Some(out.into_iter().map(|p| p.trim().to_string()).filter(|p| !p.is_empty()).collect())
}

/// A command's program, with its subcommand where it has them. None for one that runs others, or
/// that sets variables first (`LD_PRELOAD=… ls`).
fn family(piece: &str) -> Option<String> {
    let mut words = piece.split_whitespace();
    let program = words.next()?;
    if program.contains(['=', '$', '\'', '"', '*', '~']) {
        return None;
    }
    // A program named by its path is not the one the name alone would run.
    let name = program.rsplit('/').next().unwrap_or(program);
    if RUNS_OTHERS.contains(&name) {
        return None;
    }
    // `find -exec`, `git -c alias`: words that run something else.
    if piece.split_whitespace().any(|w| matches!(w, "-exec" | "-execdir" | "-ok" | "-delete")) {
        return None;
    }
    if !WITH_SUBCOMMANDS.contains(&name) {
        return Some(program.to_string());
    }
    let sub = words.next()?;
    (!sub.starts_with('-') && sub.chars().all(|c| c.is_ascii_alphanumeric() || "-_:".contains(c))).then(|| format!("{program} {sub}"))
}

/// Kills a child's entire process group on Unix so backgrounded/grandchild processes do not survive
/// timeout or cancellation.
#[cfg(unix)]
fn kill_process_group(pid: u32) {
    if pid > 1 && pid <= i32::MAX as u32 {
        unsafe extern "C" {
            fn kill(pid: i32, sig: i32) -> i32;
        }
        // SAFETY: `pid > 1`, so `-(pid as i32)` targets only the child's own process group (SIGKILL = 9).
        unsafe {
            kill(-(pid as i32), 9);
        }
    }
}

struct ChildGroupGuard {
    child: tokio::process::Child,
    #[cfg(unix)]
    pgid: Option<u32>,
}

impl ChildGroupGuard {
    fn kill_all(&mut self) {
        #[cfg(unix)]
        if let Some(pid) = self.pgid.take() {
            kill_process_group(pid);
        }
        let _ = self.child.start_kill();
    }
}

impl Drop for ChildGroupGuard {
    fn drop(&mut self) {
        self.kill_all();
    }
}

/// What a command has printed so far, and whether some was left out: kept outside the read so
/// a command stopped for time still shows what it got to (stage 34.1).
type Printed = std::sync::Arc<std::sync::Mutex<(Vec<u8>, bool)>>;

/// Reads up to `cap` bytes and lets the rest go, so the command is never held up.
async fn read_bounded<R: tokio::io::AsyncRead + Unpin>(mut reader: R, cap: usize, into: Printed) {
    use tokio::io::AsyncReadExt;
    let mut chunk = [0u8; 8192];
    while let Ok(n) = reader.read(&mut chunk).await {
        if n == 0 {
            break;
        }
        let mut printed = into.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let (out, truncated) = &mut *printed;
        if out.len() < cap {
            let take = (cap - out.len()).min(n);
            out.extend_from_slice(&chunk[..take]);
            if take < n {
                *truncated = true;
            }
        } else {
            *truncated = true;
        }
    }
}

fn taken(printed: &Printed) -> (Vec<u8>, bool) {
    std::mem::take(&mut *printed.lock().unwrap_or_else(std::sync::PoisonError::into_inner))
}

/// What a command printed, out and errors together, cut to fit.
fn printed_text(out_bytes: &[u8], out_cut: bool, err_bytes: &[u8], err_cut: bool) -> String {
    let mut text = String::from_utf8_lossy(out_bytes).into_owned();
    let errors = String::from_utf8_lossy(err_bytes);
    if !errors.trim().is_empty() {
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str(&errors);
    }
    let mut truncated = out_cut || err_cut;
    if text.len() > MOST_TEXT {
        let mut cut = MOST_TEXT;
        while !text.is_char_boundary(cut) {
            cut -= 1;
        }
        text.truncate(cut);
        truncated = true;
    }
    if truncated {
        text.push_str("\n… (output cut short)");
    }
    text
}

/// What the bot is told when a command runs out of time (stage 34.1, after MausBot 0.1.187): it
/// may or may not have done its work, so it looks before running it again.
fn out_of_time(limit: Duration, text: &str) -> String {
    let secs = limit.as_secs();
    let took = if secs.is_multiple_of(60) && secs >= 60 {
        let minutes = secs / 60;
        if minutes == 1 { "a minute".to_string() } else { format!("{minutes} minutes") }
    } else {
        format!("{secs} seconds")
    };
    let mut said = format!(
        "It ran for {took} without finishing, so it was stopped. Whether it did what it was meant to is unknown: it may have \
         finished some or all of its work, or none. Before running it again, check what it would have changed (files, \
         installs, messages sent) so nothing is done twice. For long work, run it in smaller steps."
    );
    if text.trim().is_empty() {
        said.push_str("\nIt printed nothing before it was stopped.");
    } else {
        said.push_str("\nWhat it printed before it was stopped:\n");
        said.push_str(text);
    }
    said
}

pub(crate) async fn run_command_for(
    command: &str,
    folder: &Path,
    limit: Duration,
    wrapped: Option<WrappedCommand>,
) -> Result<String, String> {
    let mut cmd = if let Some(w) = wrapped {
        let mut c = tokio::process::Command::new(&w.program);
        c.args(&w.args);
        #[cfg(not(windows))]
        c.process_group(0);
        c
    } else {
        #[cfg(windows)]
        {
            let mut c = tokio::process::Command::new("powershell");
            c.args(["-NoProfile", "-NonInteractive", "-Command", command]);
            c.creation_flags(0x0800_0000);
            c
        }
        #[cfg(not(windows))]
        {
            let mut c = tokio::process::Command::new("sh");
            c.args(["-c", command]);
            c.process_group(0);
            c
        }
    };
    // Catbot's own settings and the AIs' keys are not the bot's.
    for (name, _) in std::env::vars_os() {
        let word = name.to_string_lossy().to_uppercase();
        if word.starts_with("CATBOT_") || word.ends_with("_API_KEY") {
            cmd.env_remove(&name);
        }
    }
    // Apps launched from Finder/Dock on macOS inherit a minimal PATH without Homebrew or /usr/local/bin.
    #[cfg(target_os = "macos")]
    {
        let mut dirs: Vec<PathBuf> = std::env::var_os("PATH")
            .map(|p| std::env::split_paths(&p).collect())
            .unwrap_or_default();
        for extra in ["/opt/homebrew/bin", "/opt/homebrew/sbin", "/usr/local/bin"] {
            let p = PathBuf::from(extra);
            if p.is_dir() && !dirs.contains(&p) {
                dirs.push(p);
            }
        }
        if let Ok(joined) = std::env::join_paths(dirs) {
            cmd.env("PATH", joined);
        }
    }
    let mut child = cmd
        .current_dir(folder)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|err| format!("couldn't run it: {err}"))?;
    let stdout = child.stdout.take().expect("stdout is piped");
    let stderr = child.stderr.take().expect("stderr is piped");
    #[cfg(unix)]
    let pgid = child.id();
    let mut guard = ChildGroupGuard {
        child,
        #[cfg(unix)]
        pgid,
    };

    let cap = MOST_TEXT + 4096;
    let (out, err) = (Printed::default(), Printed::default());
    let run_fut = async {
        let (_, _, status_res) = tokio::join!(read_bounded(stdout, cap, out.clone()), read_bounded(stderr, cap, err.clone()), guard.child.wait());
        status_res
    };

    let status = match tokio::time::timeout(limit, run_fut).await {
        Ok(Ok(done)) => {
            #[cfg(unix)]
            {
                guard.pgid = None;
            }
            done
        }
        Ok(Err(err)) => return Err(format!("couldn't run it: {err}")),
        Err(_) => {
            guard.kill_all();
            let ((out_bytes, out_cut), (err_bytes, err_cut)) = (taken(&out), taken(&err));
            return Err(out_of_time(limit, &printed_text(&out_bytes, out_cut, &err_bytes, err_cut)));
        }
    };

    let ((out_bytes, out_cut), (err_bytes, err_cut)) = (taken(&out), taken(&err));
    let text = printed_text(&out_bytes, out_cut, &err_bytes, err_cut);
    let code = status.code().map(|c| c.to_string()).unwrap_or_else(|| "a signal".into());
    if status.success() {
        Ok(if text.trim().is_empty() { "(done, nothing printed)".into() } else { text })
    } else {
        Err(format!("It stopped with {code}.\n{text}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_always_covers_a_family_and_never_what_could_hide_more() {
        for (line, kind) in [
            ("cargo test -p x", "command:cargo test"),
            ("ls -la && git status", "command:ls + command:git status"),
            ("cargo build 2>&1 | tail -5", "command:cargo build + command:tail"),
            ("grep 'a;b' x > /dev/null", "command:grep"),
            ("echo \"a > b\"", "command:echo"),
        ] {
            assert_eq!(command_kind(line), kind, "{line}");
        }
        for line in [
            "ls $(rm -rf x)", "echo `id`", "sudo ls", "bash -c 'x'", "echo hi > ~/.bashrc", "echo hi >> x", "(ls)", "LD_PRELOAD=x ls",
            "find . -exec rm {} ;", "find . -delete", "git -c x=y status", "echo \"$(id)\"", "", "echo 'open", "ls \\\n; rm x", "cat <(id)",
        ] {
            assert_eq!(command_kind(line), "command!", "{line}");
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_command_out_of_time_is_stopped_with_its_children_and_says_so() {
        let dir = tempfile::tempdir().unwrap();
        let said = run_command_for("echo started; (sleep 1; touch late) & sleep 30", dir.path(), Duration::from_millis(300), None).await.unwrap_err();
        assert!(said.contains("is unknown") && said.contains("started"), "{said}");
        tokio::time::sleep(Duration::from_millis(1300)).await;
        assert!(!dir.path().join("late").exists());
        assert!(run_command_for("echo no; exit 3", dir.path(), COMMAND_TIME, None).await.unwrap_err().contains("stopped with 3"));
        let long = run_command_for("yes | head -c 300000", dir.path(), COMMAND_TIME, None).await.unwrap();
        assert!(long.len() < 101_000 && long.ends_with("(output cut short)"));
    }
}
