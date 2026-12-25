//! What Claude Code is started with, and the lines it is sent.

use std::path::{Path, PathBuf};

use base64::Engine as _;
use engine_port::{EngineTurn, TurnImage};
use serde_json::{Value, json};

/// Looks like `@` and names no file.
pub const OTHER_AT: &str = "\u{ff20}";

/// The arguments after the program's name. A long system prompt is in `prompt_file`.
pub fn args(turn: &EngineTurn, resume: Option<&str>, prompt_file: Option<&Path>) -> Vec<String> {
    if turn.bare {
        return bare_args(turn, prompt_file);
    }
    let mut args: Vec<String> = [
        "-p",
        "--output-format",
        "stream-json",
        "--input-format",
        "stream-json",
        "--verbose", // stream-json output requires it
        "--include-partial-messages",
        "--permission-mode",
        turn.mode.as_str(),
        // Without these a bot gets this machine's MCP servers, plugins, hooks and CLAUDE.md.
        "--strict-mcp-config",
        "--setting-sources",
        "project",
    ]
    .map(String::from)
    .to_vec();
    let mut add = |flag: &str, value: String| args.extend([flag.to_string(), value]);
    if !turn.model.is_empty() {
        add("--model", turn.model.clone());
    }
    if let Some(effort) = turn.effort.as_deref().filter(|e| !e.is_empty()) {
        add("--effort", effort.into());
    }
    for dir in turn.folders.writable.iter().chain(&turn.folders.read_only) {
        add("--add-dir", dir.to_string_lossy().into_owned());
    }
    for rule in read_only_rules(&turn.folders.read_only) {
        add("--disallowedTools", rule);
    }
    match prompt_file {
        Some(file) => add("--append-system-prompt-file", file.to_string_lossy().into_owned()),
        None if !turn.instructions.trim().is_empty() => add("--append-system-prompt", turn.instructions.clone()),
        None => {}
    }
    match resume {
        Some(id) => add("--resume", id.into()),
        None => add("--session-id", uuid::Uuid::new_v4().to_string()),
    }
    args
}

/// A question with nothing in reach: no built-in tools, no MCP servers, no settings or CLAUDE.md, no
/// folder but the empty one it runs in.
fn bare_args(turn: &EngineTurn, prompt_file: Option<&Path>) -> Vec<String> {
    let mut args: Vec<String> = ["-p", "--output-format", "stream-json", "--input-format", "stream-json", "--verbose", "--include-partial-messages"].map(String::from).to_vec();
    let mut add = |flag: &str, value: &str| args.extend([flag.to_string(), value.to_string()]);
    add("--tools", "");
    add("--setting-sources", "");
    add("--permission-mode", "default");
    match prompt_file {
        Some(file) => add("--system-prompt-file", &file.to_string_lossy()),
        None => add("--system-prompt", &turn.instructions),
    }
    if !turn.model.is_empty() {
        add("--model", &turn.model);
    }
    args.push("--strict-mcp-config".into());
    args
}

/// Claude Code's deny rules for read-only folders. `Edit(//path/**)` covers every tool that edits
/// files. A folder reached by a link gets a rule for where it leads too.
fn read_only_rules(dirs: &[PathBuf]) -> Vec<String> {
    let mut rules = Vec::new();
    for dir in dirs {
        let real = dir.canonicalize().ok();
        for path in std::iter::once(dir.clone()).chain(real.filter(|r| r != dir)) {
            let rule = format!("Edit(/{}/**)", path.to_string_lossy().trim_end_matches('/'));
            if !rules.contains(&rule) {
                rules.push(rule);
            }
        }
    }
    rules
}

/// The person's message, as the one line the program reads.
pub fn user_line(text: &str, images: &[TurnImage]) -> String {
    let content = if images.is_empty() {
        json!(text)
    } else {
        let mut parts: Vec<Value> = images
            .iter()
            .map(|i| json!({ "type": "image", "source": { "type": "base64", "media_type": i.mime, "data": base64::engine::general_purpose::STANDARD.encode(&i.bytes) } }))
            .collect();
        if !text.trim().is_empty() {
            parts.push(json!({ "type": "text", "text": text }));
        }
        json!(parts)
    };
    format!("{}\n", json!({ "type": "user", "message": { "role": "user", "content": content } }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_command_line_is_the_one_that_works() {
        let mut turn = EngineTurn::new(uuid::Uuid::new_v4(), "bot", ".");
        turn.model = "sonnet".into();
        turn.instructions = "You are Assistant.".into();
        turn.folders.writable = vec!["/home/you/Vault".into()];
        turn.folders.read_only = vec!["/home/you/Pictures".into()];
        let line = args(&turn, None, None).join(" ");
        for part in [
            "-p --output-format stream-json --input-format stream-json --verbose",
            "--permission-mode default --strict-mcp-config --setting-sources project",
            "--model sonnet",
            "--add-dir /home/you/Vault --add-dir /home/you/Pictures",
            "--disallowedTools Edit(//home/you/Pictures/**)",
            "--append-system-prompt You are Assistant.",
            "--session-id ",
        ] {
            assert!(line.contains(part), "{part} in {line}");
        }
        let resumed = args(&turn, Some("abc"), Some(Path::new("/tmp/x.md"))).join(" ");
        assert!(resumed.ends_with("--append-system-prompt-file /tmp/x.md --resume abc") && !resumed.contains("You are Assistant."));
    }

    #[test]
    fn a_bare_question_has_nothing_in_reach() {
        let mut turn = EngineTurn::new(uuid::Uuid::new_v4(), "bot", ".");
        turn.bare = true;
        turn.mode = engine_port::ApprovalMode::BypassPermissions;
        turn.instructions = "Name it.".into();
        turn.folders.writable = vec!["/home/you/Vault".into()];
        let args = args(&turn, Some("old"), None);
        let after = |flag: &str| args.iter().position(|a| a == flag).map(|at| args[at + 1].as_str());
        assert_eq!((after("--tools"), after("--setting-sources"), after("--permission-mode")), (Some(""), Some(""), Some("default")));
        assert_eq!(after("--system-prompt"), Some("Name it."));
        for never in ["--add-dir", "--resume", "--mcp-config", "--allowedTools"] {
            assert_eq!(after(never), None, "{never}");
        }
    }
}
