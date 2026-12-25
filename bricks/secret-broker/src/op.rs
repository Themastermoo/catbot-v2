//! Runs the 1Password program. The token goes in its environment, never in its arguments.

use std::process::Stdio;
use std::time::Duration;

/// The program to run: the one given, or `op` on the PATH.
pub(crate) fn found(given: Option<&[String]>) -> Option<Vec<String>> {
    if let Some(words) = given {
        return Some(words.to_vec()).filter(|w| !w.is_empty());
    }
    let there = std::env::var_os("PATH").is_some_and(|path| std::env::split_paths(&path).any(|dir| dir.join("op").is_file()));
    there.then(|| vec!["op".into()])
}

pub(crate) async fn run(given: Option<&[String]>, token: &str, args: &[&str]) -> Result<String, String> {
    let words = found(given).ok_or("the 1Password program (op) isn't installed on this computer")?;
    let mut command = tokio::process::Command::new(&words[0]);
    command.args(&words[1..]).args(args).env("OP_SERVICE_ACCOUNT_TOKEN", token).env_remove("OP_FORMAT").stdin(Stdio::null()).kill_on_drop(true);
    let output = tokio::time::timeout(Duration::from_secs(60), command.output()).await.map_err(|_| "1Password took too long")?.map_err(|e| format!("couldn't run op: {e}"))?;
    if output.status.success() {
        return String::from_utf8(output.stdout).map_err(|_| "that secret isn't text".into());
    }
    let said = String::from_utf8_lossy(&output.stderr);
    let said = said.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("it didn't work").trim();
    // "[ERROR] 2026/11/17 18:00:00 what went wrong": just what went wrong.
    let said = said.trim_start_matches("[ERROR]").trim();
    let mut words = said.splitn(3, ' ');
    let stamped = matches!((words.next(), words.next()), (Some(d), Some(t)) if d.contains('/') && t.contains(':') && d.starts_with(|c: char| c.is_ascii_digit()));
    Err(if stamped { words.next().unwrap_or(said) } else { said }.to_string())
}
