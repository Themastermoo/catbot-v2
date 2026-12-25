//! Grok's steering: with `[ui] follow_up_behavior = "steer"` in its `config.toml`, a second
//! `session/prompt` is taken into the running turn at its next step. Catbot adds the line for a
//! signed-in Grok, never over a choice the person made.

use std::time::Duration;

use engine_kit::{Homes, RpcLink, write_private};
use engine_port::{Steering, SteeringOpen};
use serde_json::json;

pub const ID: &str = "grok-cli";

/// What `follow_up_behavior` is set to under `[ui]`, if it's set.
fn follow_up(config: &str) -> Option<String> {
    let mut in_ui = false;
    for line in config.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_ui = line == "[ui]";
            continue;
        }
        if in_ui && let Some((key, value)) = line.split_once('=') && key.trim() == "follow_up_behavior" {
            return Some(value.split('#').next().unwrap_or("").trim().trim_matches(['"', '\'']).to_string());
        }
    }
    None
}

/// The config with steering turned on, or None to leave it as it is (set already, by Catbot
/// or the person).
fn with_steer(config: &str) -> Option<String> {
    if follow_up(config).is_some() || config.lines().any(|l| l.trim_start().starts_with("follow_up_behavior")) {
        return None;
    }
    let eol = if config.contains("\r\n") { "\r\n" } else { "\n" };
    let line = format!("follow_up_behavior = \"steer\"{eol}");
    let lines: Vec<&str> = config.split_inclusive('\n').collect();
    if let Some(at) = lines.iter().position(|l| l.trim() == "[ui]") {
        let mut out: String = lines[..=at].concat();
        if !out.ends_with('\n') {
            out.push_str(eol);
        }
        out.push_str(&line);
        out.push_str(&lines[at + 1..].concat());
        return Some(out);
    }
    let mut out = config.to_string();
    if !out.is_empty() && !out.ends_with('\n') {
        out.push_str(eol);
    }
    if !out.is_empty() {
        out.push_str(eol);
    }
    out.push_str(&format!("[ui]{eol}{line}"));
    Some(out)
}

/// Turns steering on in the config of a signed-in Grok, when nothing is set yet.
pub fn ensure_steer(homes: &Homes) {
    let home = homes.grok();
    if !home.join("auth.json").is_file() {
        return;
    }
    let path = home.join("config.toml");
    let config = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(_) => return,
    };
    let Some(next) = with_steer(&config) else { return };
    // It may hold keys: private from its first byte, then moved into place.
    let staged = home.join(format!("config.toml.catbot-{}.tmp", std::process::id()));
    if write_private(&staged, next.as_bytes()).and_then(|_| std::fs::rename(&staged, &path)).is_err() {
        let _ = std::fs::remove_file(&staged);
    }
}

/// Whether Grok takes words in the middle of a turn now.
pub fn steers(homes: &Homes) -> bool {
    std::fs::read_to_string(homes.grok().join("config.toml")).ok().and_then(|c| follow_up(&c)).is_some_and(|v| v == "steer")
}

pub fn open(steering: &Steering, link: &RpcLink, session: &str) -> SteeringOpen {
    let (link, session) = (link.clone(), session.to_string());
    steering.open(move |text| {
        let (link, ask) = (link.clone(), json!({ "sessionId": session, "prompt": [{ "type": "text", "text": text }] }));
        // Its answer comes when the words are taken in, which can be a long step away.
        async move { link.call("session/prompt", ask, Some(Duration::from_secs(600))).await.is_ok() }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steering_is_turned_on_only_where_nothing_is_set() {
        assert_eq!(with_steer("").as_deref(), Some("[ui]\nfollow_up_behavior = \"steer\"\n"));
        assert_eq!(with_steer("a = 1\n[ui]\nx = 2\n").as_deref(), Some("a = 1\n[ui]\nfollow_up_behavior = \"steer\"\nx = 2\n"));
        assert_eq!(with_steer("[ui]\nfollow_up_behavior = \"queue\"\n"), None, "the person's choice stays");
    }
}
