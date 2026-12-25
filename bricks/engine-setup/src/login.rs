//! A maker's install line, and a program's own login command, run without a terminal.
//!
//! The login prints the page to open and, for a device sign-in, a code. Its words are read to the
//! end: a program whose output nobody takes stops in the middle.

use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use engine_kit::{Homes, command};
use tokio::io::{AsyncBufReadExt, AsyncRead, BufReader};
use tokio::sync::mpsc;

/// How long a sign-in may wait for the person, and an install for its download.
const SIGN_IN_WAIT: Duration = Duration::from_secs(600);
const INSTALL_WAIT: Duration = Duration::from_secs(900);
/// How long to look for the page before showing what there is.
const LINK_WAIT: Duration = Duration::from_secs(20);

/// What a sign-in shows the person: the page, and the code to type there when it gives one.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Shown {
    pub url: Option<String>,
    pub code: Option<String>,
    /// The program waits for a code from the page, typed back to it: Claude Code's
    /// manual sign-in, when it thinks the browser can't hand the sign-in back by itself.
    pub asks_code: bool,
}

/// Whether a program asks for the code its sign-in page shows ("After you sign in, paste the
/// code shown.", "Paste code here >").
pub fn asks_for_code(text: &str) -> bool {
    let text = text.to_lowercase();
    text.contains("paste the code") || text.contains("paste code here")
}

/// The first address in some text that starts with `page` ("https://" for any), without the
/// punctuation around it.
pub fn link_in(text: &str, page: &str) -> Option<String> {
    // A terminal colour can sit right against it.
    text.split(|c: char| c.is_whitespace() || c.is_control())
        .filter_map(|word| word.find(page).map(|at| &word[at..]))
        .map(|word| word.trim_end_matches(|c: char| ".,;:)]}>\"'".contains(c)).to_string())
        .find(|url| url.len() > page.len())
}

/// A device sign-in's code: the word after "code" ("Enter code ABCD-1234", "User code: WXYZ-5678"),
/// or the address's own `user_code`.
pub fn code_in(text: &str, url: Option<&str>) -> Option<String> {
    let from_link = url.and_then(|u| reqwest::Url::parse(u).ok()).and_then(|u| u.query_pairs().find(|(k, _)| k == "user_code").map(|(_, v)| v.into_owned()));
    let looks = |w: &str| (4..=16).contains(&w.len()) && w.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') && w.chars().any(|c| c.is_ascii_digit() || c == '-');
    let from_text = || {
        let words: Vec<&str> = text.split_whitespace().collect();
        words.windows(2).find_map(|w| {
            let label = w[0].trim_end_matches(':').to_lowercase();
            let value = w[1].trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '-');
            (label == "code" && looks(value)).then(|| value.to_string())
        })
    };
    from_link.or_else(from_text)
}

/// Reads a stream's lines into `tx`, to its end, whatever bytes it holds.
fn pump(stream: impl AsyncRead + Unpin + Send + 'static, tx: mpsc::UnboundedSender<String>) {
    tokio::spawn(async move {
        let mut reader = BufReader::new(stream);
        let mut line = Vec::new();
        while reader.read_until(b'\n', &mut line).await.is_ok_and(|n| n > 0) {
            // Read on even when nobody listens any more: a full pipe would stop the program.
            let _ = tx.send(String::from_utf8_lossy(&line).trim_end().to_string());
            line.clear();
        }
    });
}

/// The last thing a program said, for when it failed.
fn last_words(lines: &[String]) -> String {
    let said: Vec<&str> = lines.iter().map(|l| l.trim()).filter(|l| !l.is_empty()).collect();
    said.iter().rev().take(3).rev().cloned().collect::<Vec<_>>().join(" · ").chars().take(400).collect()
}

/// Runs a program's own login command. Gives back what to show once its page is known (or once
/// it has waited a while: some programs open the browser themselves and print nothing), the
/// program's input (for a code typed back to it), and the task that waits for it to
/// finish; `finished` hears how it ended. `page` is how the sign-in page's address starts, so
/// another link the program prints isn't taken for it. With `hide`, the
/// program is told there is no display, so it prints its page and the caller opens it.
pub async fn sign_in(
    program: &Path,
    args: &[String],
    env: Vec<(&'static str, String)>,
    homes: &Homes,
    page: &str,
    hide: bool,
    finished: impl FnOnce(Result<(), String>) + Send + 'static,
) -> Result<(Shown, Option<tokio::process::ChildStdin>, tokio::task::JoinHandle<()>), String> {
    // Its input stays open, so a code from the page can be typed back to it.
    let mut command = command(program, homes);
    command.args(args).envs(env);
    // Antigravity only prints its page where there's no display to open it on.
    if hide {
        command.env_remove("DISPLAY").env_remove("WAYLAND_DISPLAY");
    }
    let mut child = command.spawn().map_err(|e| format!("couldn't start {}: {e}", program.display()))?;
    let input = child.stdin.take();
    let (tx, mut rx) = mpsc::unbounded_channel();
    pump(child.stdout.take().expect("stdout is piped"), tx.clone());
    pump(child.stderr.take().expect("stderr is piped"), tx);

    let mut said: Vec<String> = Vec::new();
    let mut shown = Shown::default();
    let looking = tokio::time::sleep(LINK_WAIT);
    tokio::pin!(looking);
    // The page, and a moment more for a code printed on the next line.
    let mut grace: Option<std::pin::Pin<Box<tokio::time::Sleep>>> = None;
    let mut ended = None;
    loop {
        tokio::select! {
            line = rx.recv() => match line {
                Some(line) => {
                    said.push(line);
                    let text = said.join("\n");
                    if shown.url.is_none() {
                        shown.url = link_in(&text, page);
                        if shown.url.is_some() {
                            grace = Some(Box::pin(tokio::time::sleep(Duration::from_millis(1500))));
                        }
                    }
                    shown.code = code_in(&text, shown.url.as_deref());
                    shown.asks_code = asks_for_code(&text);
                    if shown.url.is_some() && shown.code.is_some() {
                        break;
                    }
                }
                None => {
                    ended = Some(child.wait().await);
                    break;
                }
            },
            _ = async { grace.as_mut().expect("set").await }, if grace.is_some() => break,
            _ = &mut looking => break,
        }
    }
    let task = tokio::spawn(async move {
        let status = match ended {
            Some(status) => status,
            None => {
                // Keep reading, so it never blocks on a full pipe, and keep its last words.
                let reading = async {
                    while let Some(line) = rx.recv().await {
                        said.push(line);
                        // Only its last words are wanted.
                        said.drain(..said.len().saturating_sub(50));
                    }
                    child.wait().await
                };
                match tokio::time::timeout(SIGN_IN_WAIT, reading).await {
                    Ok(status) => status,
                    Err(_) => {
                        finished(Err("it waited ten minutes without a sign-in".into()));
                        return;
                    }
                }
            }
        };
        finished(match status {
            Ok(s) if s.success() => Ok(()),
            Ok(_) => Err(last_words(&said)).map_err(|w| if w.is_empty() { "it stopped without signing in".to_string() } else { w }),
            Err(e) => Err(e.to_string()),
        });
    });
    Ok((shown, input, task))
}

/// Runs an install line from the program's maker in a shell; `progress` hears each line it prints
/// and `finished` how it ended.
pub fn install(
    line: &str,
    homes: &Homes,
    progress: impl Fn(&str) + Send + Sync + 'static,
    finished: impl FnOnce(Result<(), String>) + Send + 'static,
) -> Result<tokio::task::JoinHandle<()>, String> {
    // The line is one of Catbot's own, never built from what someone typed.
    let (shell, flag) = if cfg!(windows) { ("cmd", "/C") } else { ("bash", "-c") };
    let mut command = command(Path::new(shell), homes);
    command.args([flag, line]).stdin(Stdio::null());
    let mut child = command.spawn().map_err(|e| format!("couldn't run the installer: {e}"))?;
    let (tx, mut rx) = mpsc::unbounded_channel();
    pump(child.stdout.take().expect("stdout is piped"), tx.clone());
    pump(child.stderr.take().expect("stderr is piped"), tx);
    Ok(tokio::spawn(async move {
        let mut said = Vec::new();
        let run = async {
            while let Some(line) = rx.recv().await {
                progress(&line);
                said.push(line);
                said.drain(..said.len().saturating_sub(50));
            }
            child.wait().await
        };
        finished(match tokio::time::timeout(INSTALL_WAIT, run).await {
            Err(_) => Err("the installer took more than fifteen minutes".into()),
            Ok(Ok(s)) if s.success() => Ok(()),
            Ok(Ok(_)) => Err(match last_words(&said) {
                w if w.is_empty() => "the installer stopped with an error".into(),
                w => format!("the installer stopped: {w}"),
            }),
            Ok(Err(e)) => Err(e.to_string()),
        });
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_page_and_code_are_read_from_what_it_prints() {
        let text = "Please visit https://auth.kimi.com/device?x=1, then\nenter code: ABCD-1234.";
        assert_eq!(link_in(text, "https://").as_deref(), Some("https://auth.kimi.com/device?x=1"));
        assert_eq!(code_in(text, None).as_deref(), Some("ABCD-1234"));
        assert_eq!(code_in("Your one-time code WXYZ-9876", None).as_deref(), Some("WXYZ-9876"));
        assert_eq!(code_in("", Some("https://x.ai/device?user_code=QQ-77")).as_deref(), Some("QQ-77"));
        // Claude Code's manual sign-in asks for the page's code, and has none of its own to show.
        let manual = "The browser can't return the sign-in to Claude Code automatically. After you sign in, paste the code shown.";
        assert!(asks_for_code(manual) && asks_for_code("Paste code here > ") && !asks_for_code("Opening your browser…"));
        assert_eq!(code_in(manual, None), None);
        assert_eq!(code_in("Open the page to sign in with your code", None), None, "a plain word isn't a code");
        assert_eq!(link_in("Opening (https://claude.ai/oauth/authorize?a=b)", "https://"), Some("https://claude.ai/oauth/authorize?a=b".into()));
        assert_eq!(link_in("http://localhost:1/x only", "https://"), None);
        assert_eq!(link_in("\u{1b}[34mhttps://a.b/c\u{1b}[0m", "https://").as_deref(), Some("https://a.b/c"));
        assert_eq!(link_in("Terms: https://antigravity.google/terms\nhttps://accounts.google.com/o/x?y=1", "https://accounts.google.com/").as_deref(), Some("https://accounts.google.com/o/x?y=1"));
    }
}
