//! Runs one step of a script skill: a command, or one HTTP request.
//!
//! No shell takes part. A step is cut into words, and the words are the program and its
//! arguments, so nothing in it can grow into a second command.

use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

const STEP_TIME: Duration = Duration::from_secs(600);
const MOST_OUTPUT: usize = 20_000;
/// What a step gets of Catbot's environment: enough to run, none of its keys.
const PASSED_ON: &[&str] = &["PATH", "HOME", "USER", "LOGNAME", "SHELL", "LANG", "LC_ALL", "TZ", "TMPDIR", "TERM", "CARGO_HOME", "RUSTUP_HOME", "XDG_RUNTIME_DIR", "XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_CACHE_HOME"];

#[derive(Debug, PartialEq)]
pub(crate) enum Action {
    Run(Vec<String>),
    Request { method: String, url: String },
}

/// `METHOD https://...` and nothing more. A link may hold & and ;, which mean nothing there.
fn is_request(action: &str) -> bool {
    let mut words = action.split_whitespace();
    let shaped = words.next().is_some_and(|m| m.chars().all(|c| c.is_ascii_uppercase())) && words.next().is_some_and(|u| u.starts_with("http://") || u.starts_with("https://"));
    shaped && words.next().is_none()
}

/// Cuts a step into words the way a shell would, quotes and all, but refuses what needs a shell.
pub(crate) fn read(action: &str) -> Result<Action, String> {
    let mut words: Vec<String> = Vec::new();
    let mut word: Option<String> = None;
    let mut quote: Option<char> = None;
    let mut chars = action.chars();
    while let Some(c) = chars.next() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some('"'), '\\') | (None, '\\') => word.get_or_insert_default().push(chars.next().ok_or("the step ends in a \\")?),
            (Some(_), c) => word.get_or_insert_default().push(c),
            (None, '"' | '\'') => {
                quote = Some(c);
                word.get_or_insert_default();
            }
            (None, c) if c.is_whitespace() => words.extend(word.take()),
            (None, '|' | '&' | ';' | '<' | '>' | '`' | '$') if !is_request(action) => {
                return Err(format!("the step uses {c}, which needs a shell; put it in a script file and run that"));
            }
            (None, c) => word.get_or_insert_default().push(c),
        }
    }
    if quote.is_some() {
        return Err("the step has a quote that isn't closed".into());
    }
    words.extend(word);
    match words.as_slice() {
        [] => Err("the step is empty".into()),
        [method, url] if url.starts_with("http://") || url.starts_with("https://") => {
            if !["GET", "POST", "PUT", "PATCH", "DELETE", "HEAD"].contains(&method.as_str()) {
                return Err(format!("{method} isn't a way to make a web request"));
            }
            Ok(Action::Request { method: method.clone(), url: url.clone() })
        }
        _ => Ok(Action::Run(words)),
    }
}

fn short(text: &str) -> String {
    let count = text.chars().count();
    if count <= MOST_OUTPUT { text.into() } else { format!("(cut short)\n{}", text.chars().skip(count - MOST_OUTPUT).collect::<String>()) }
}

/// Runs a step and waits for it. Call it where blocking is fine. `stopped` ends it early.
pub(crate) fn run(action: &str, folder: &Path, http: &reqwest::Client, now: &tokio::runtime::Handle, stopped: &AtomicBool) -> Result<Value, String> {
    match read(action)? {
        Action::Request { method, url } => now.block_on(async {
            let method = method.parse().map_err(|_| "that isn't a way to make a web request")?;
            let answer = http.request(method, &url).timeout(Duration::from_secs(120)).send().await.map_err(|e| format!("couldn't reach it: {e}"))?;
            let status = answer.status();
            let text = short(&answer.text().await.unwrap_or_default());
            if status.is_success() { Ok(json!({ "status": status.as_u16(), "output": text })) } else { Err(format!("it answered {status}: {text}")) }
        }),
        Action::Run(words) => run_command(&words, folder, stopped),
    }
}

fn run_command(words: &[String], folder: &Path, stopped: &AtomicBool) -> Result<Value, String> {
    let mut command = Command::new(&words[0]);
    command.args(&words[1..]).current_dir(folder).env_clear().stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    for name in PASSED_ON {
        if let Some(value) = std::env::var_os(name) {
            command.env(name, value);
        }
    }
    let mut child = command.spawn().map_err(|e| format!("couldn't start {}: {e}", words[0]))?;
    let (tx, output) = mpsc::channel();
    for pipe in [child.stdout.take().map(|p| Box::new(p) as Box<dyn Read + Send>), child.stderr.take().map(|p| Box::new(p) as Box<dyn Read + Send>)].into_iter().flatten() {
        let tx = tx.clone();
        std::thread::spawn(move || {
            let mut pipe = pipe;
            let mut piece = [0; 8192];
            while let Ok(n @ 1..) = pipe.read(&mut piece) {
                if tx.send(piece[..n].to_vec()).is_err() {
                    break;
                }
            }
        });
    }
    drop(tx);
    let started = Instant::now();
    let mut said = Vec::new();
    let status = loop {
        while let Ok(piece) = output.recv_timeout(Duration::from_millis(50)) {
            said.extend(piece);
            // Keep the end, where the result is.
            if said.len() > MOST_OUTPUT * 8 {
                said.drain(..MOST_OUTPUT * 4);
            }
        }
        if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
            break status;
        }
        let why = if stopped.load(Ordering::SeqCst) { "stopped" } else if started.elapsed() > STEP_TIME { "it took more than 10 minutes, so it was stopped" } else { "" };
        if !why.is_empty() {
            let _ = child.kill();
            let _ = child.wait();
            return Err(why.into());
        }
        if output.recv_timeout(Duration::from_millis(1)) == Err(mpsc::RecvTimeoutError::Disconnected) {
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    while let Ok(piece) = output.recv_timeout(Duration::from_millis(200)) {
        said.extend(piece);
    }
    let text = short(String::from_utf8_lossy(&said).trim());
    if status.success() { Ok(json!({ "output": text })) } else { Err(format!("it ended with {status}\n{text}")) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_become_words_and_never_a_shell_line() {
        let run = |words: &[&str]| Ok(Action::Run(words.iter().map(|w| w.to_string()).collect()));
        assert_eq!(read("cargo test --  'a b' \"c \\\" d\" ''"), run(&["cargo", "test", "--", "a b", "c \" d", ""]));
        assert_eq!(read("GET http://127.0.0.1:9/a?b=1&c=2"), Ok(Action::Request { method: "GET".into(), url: "http://127.0.0.1:9/a?b=1&c=2".into() }));
        for bad in ["ls; rm x", "a | b", "echo $(id)", "a > b", "", "echo 'x"] {
            assert!(read(bad).is_err(), "{bad}");
        }
    }
}
