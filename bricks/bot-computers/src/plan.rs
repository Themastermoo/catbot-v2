//! What a bot's call does, checked before anything starts: a wrong call doesn't wake the computer.

use serde_json::Value;

use crate::program::Ran;

/// The screen's size.
pub(crate) const WIDTH: i64 = 1280;
pub(crate) const HEIGHT: i64 = 800;
/// The longest a command may run.
pub(crate) const MOST_SECONDS: u64 = 1800;
/// How much of a command's output a bot reads back, from the end.
pub(crate) const MOST_OUTPUT: usize = 30_000;
/// The most secrets one command gets.
const MOST_SECRETS: usize = 20;

/// What a tool call does, checked.
#[derive(Debug, PartialEq)]
pub(crate) enum Work {
    /// A command, and the secrets it gets as environment variables (name, reference).
    Shell { command: String, seconds: u64, secrets: Vec<(String, String)> },
    /// A secret put into a file.
    SecretFile { reference: String, path: String },
    /// xdotool's arguments, and what to tell the bot.
    Screen { args: Vec<String>, said: String },
    Screenshot,
    Open(String),
}

pub(crate) fn plan(name: &str, args: &Value) -> Result<Work, String> {
    match name {
        "computer_run" => {
            let command = args["command"].as_str().unwrap_or_default().trim().to_string();
            if command.is_empty() {
                return Err("Say what command to run.".into());
            }
            let seconds = args["timeout_seconds"].as_u64().unwrap_or(120).clamp(1, MOST_SECONDS);
            let mut secrets = Vec::new();
            if let Some(asked) = args["secrets"].as_object() {
                if asked.len() > MOST_SECRETS {
                    return Err(format!("At most {} secrets for one command.", MOST_SECRETS));
                }
                for (name, reference) in asked {
                    let reference = reference.as_str().unwrap_or_default().trim();
                    secrets.push((name.clone(), reference.to_string()));
                }
            }
            Ok(Work::Shell { command, seconds, secrets })
        }
        "secret_to_file" => {
            let reference = args["reference"].as_str().unwrap_or_default().trim().to_string();
            let path = args["path"].as_str().unwrap_or_default().trim().to_string();
            if !reference.starts_with("op://") {
                return Err("A secret is named like op://Vault/Item/field (see secrets_list).".into());
            }
            if path.is_empty() || path.ends_with('/') || path.chars().any(char::is_control) {
                return Err("Say which file to put it in.".into());
            }
            Ok(Work::SecretFile { reference, path })
        }
        "computer_open" => {
            let url = args["url"].as_str().unwrap_or_default().trim().to_string();
            if !(url.starts_with("http://") || url.starts_with("https://")) || url.chars().any(char::is_whitespace) {
                return Err("Give an http:// or https:// address.".into());
            }
            Ok(Work::Open(url))
        }
        "computer_screen" => screen(args),
        _ => Err(format!("unknown tool {name}")),
    }
}

fn point(args: &Value, x: &str, y: &str) -> Result<(i64, i64), String> {
    match (args[x].as_i64(), args[y].as_i64()) {
        (Some(px), Some(py)) if (0..WIDTH).contains(&px) && (0..HEIGHT).contains(&py) => Ok((px, py)),
        (Some(_), Some(_)) => Err(format!("({x}, {y}) is off the screen: it's {WIDTH}×{HEIGHT}.")),
        _ => Err(format!("Say where: {x} and {y}.")),
    }
}

fn screen(args: &Value) -> Result<Work, String> {
    let action = args["action"].as_str().unwrap_or_default();
    let s = |v: &[&str]| v.iter().map(|a| a.to_string()).collect::<Vec<_>>();
    let at = |x: i64, y: i64| vec!["mousemove".to_string(), "--sync".into(), x.to_string(), y.to_string()];
    Ok(match action {
        "screenshot" => Work::Screenshot,
        "click" | "double_click" | "right_click" | "move" => {
            let (x, y) = point(args, "x", "y")?;
            let mut a = at(x, y);
            let said = match action {
                "click" => {
                    a.extend(s(&["click", "1"]));
                    format!("Clicked at ({x}, {y}).")
                }
                "double_click" => {
                    a.extend(s(&["click", "--repeat", "2", "--delay", "80", "1"]));
                    format!("Double-clicked at ({x}, {y}).")
                }
                "right_click" => {
                    a.extend(s(&["click", "3"]));
                    format!("Right-clicked at ({x}, {y}).")
                }
                _ => format!("Moved the pointer to ({x}, {y})."),
            };
            Work::Screen { args: a, said }
        }
        "drag" => {
            let (x, y) = point(args, "x", "y")?;
            let (tx, ty) = point(args, "to_x", "to_y")?;
            let mut a = at(x, y);
            a.extend(s(&["mousedown", "1"]));
            a.extend(at(tx, ty));
            a.extend(s(&["mouseup", "1"]));
            Work::Screen { args: a, said: format!("Dragged from ({x}, {y}) to ({tx}, {ty}).") }
        }
        "type" => {
            let text = args["text"].as_str().unwrap_or_default();
            if text.is_empty() {
                return Err("Say what to type.".into());
            }
            Work::Screen { args: vec!["type".into(), "--delay".into(), "12".into(), "--".into(), text.to_string()], said: format!("Typed {} characters.", text.chars().count()) }
        }
        "key" => {
            let keys: Vec<String> = args["keys"].as_str().unwrap_or_default().split_whitespace().map(String::from).collect();
            if keys.is_empty() {
                return Err("Say which keys, such as \"ctrl+l\" or \"Return\".".into());
            }
            if keys.iter().any(|k| !k.chars().all(|c| c.is_ascii_alphanumeric() || "+_-".contains(c))) {
                return Err("Keys are xdotool's names joined by +, such as ctrl+shift+t or Return.".into());
            }
            let said = format!("Pressed {}.", keys.join(" "));
            let mut a = vec!["key".to_string(), "--delay".into(), "60".into(), "--".into()];
            a.extend(keys);
            Work::Screen { args: a, said }
        }
        "scroll" => {
            let (x, y) = point(args, "x", "y")?;
            let direction = args["direction"].as_str().unwrap_or("down");
            let button = match direction {
                "up" => "4",
                "down" => "5",
                "left" => "6",
                "right" => "7",
                _ => return Err("Scroll up, down, left or right.".into()),
            };
            let amount = args["amount"].as_u64().unwrap_or(3).clamp(1, 30);
            let mut a = at(x, y);
            a.extend(s(&["click", "--repeat", &amount.to_string(), "--delay", "40", button]));
            Work::Screen { args: a, said: format!("Scrolled {direction} {amount} at ({x}, {y}).") }
        }
        "" => return Err("Say what to do: screenshot, click, type, key, scroll…".into()),
        other => return Err(format!("There's no screen action called {other}.")),
    })
}

/// A command's result, for the bot: its exit, then its output and errors, each cut from the end.
pub(crate) fn shell_report(ran: &Ran, seconds: u64) -> String {
    let out = tail(&String::from_utf8_lossy(&ran.out), MOST_OUTPUT);
    let err = tail(&ran.err, MOST_OUTPUT / 3);
    let exit = match ran.code {
        Some(124) | Some(137) => format!("stopped after {seconds} seconds"),
        Some(code) => format!("exit {code}"),
        None => "stopped".into(),
    };
    let mut report = exit;
    if !out.trim().is_empty() {
        report.push_str("\n--- output ---\n");
        report.push_str(out.trim_end());
    }
    if !err.trim().is_empty() {
        report.push_str("\n--- errors ---\n");
        report.push_str(err.trim_end());
    }
    report
}

/// The last `most` bytes of a text (on a character edge), saying so when it was cut.
fn tail(text: &str, most: usize) -> String {
    if text.len() <= most {
        return text.to_string();
    }
    let mut start = text.len() - most;
    while !text.is_char_boundary(start) {
        start += 1;
    }
    format!("… ({} characters before this were cut)\n{}", start, &text[start..])
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn calls_are_checked() {
        let screen = |v: Value| plan("computer_screen", &v);
        assert_eq!(screen(json!({ "action": "click", "x": 5, "y": 6 })).unwrap(), Work::Screen { args: ["mousemove", "--sync", "5", "6", "click", "1"].map(String::from).to_vec(), said: "Clicked at (5, 6).".into() });
        assert!(screen(json!({ "action": "click", "x": WIDTH, "y": 0 })).unwrap_err().contains("off the screen"));
        assert!(screen(json!({ "action": "key", "keys": "ctrl+l; rm" })).is_err());
        assert!(plan("computer_open", &json!({ "url": "file:///etc/passwd" })).is_err());
        assert!(plan("computer_open", &json!({ "url": "https://a.b --flag" })).is_err());
        assert!(matches!(plan("computer_run", &json!({ "command": "ls", "timeout_seconds": 99_999 })).unwrap(), Work::Shell { seconds: MOST_SECONDS, .. }));
        assert!(plan("secret_to_file", &json!({ "reference": "op://a/b/c", "path": "dir/" })).is_err());
        assert!(tail(&"é".repeat(10), 5).ends_with("éé"));
    }
}
