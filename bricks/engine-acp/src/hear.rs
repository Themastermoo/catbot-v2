//! An agent's updates: words, thinking and steps.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Mutex;

use engine_kit::Speaker;
use serde_json::{Value, json};

#[derive(Debug, Default)]
pub struct Heard {
    /// Whether the message has gone. Before that, updates are the agent replaying a loaded
    /// session, not this turn.
    pub listening: bool,
    open: HashSet<String>,
    /// Files the person said yes to, so the write that follows doesn't ask twice.
    pub approved: HashSet<PathBuf>,
}

pub fn update(update: &Value, speaker: &Speaker, heard: &Mutex<Heard>) {
    let mut heard = heard.lock().unwrap_or_else(|e| e.into_inner());
    if !heard.listening {
        return;
    }
    let words = update["content"]["text"].as_str().unwrap_or_default();
    let id = update["toolCallId"].as_str().unwrap_or("tool");
    match update["sessionUpdate"].as_str().unwrap_or_default() {
        "agent_message_chunk" => speaker.delta(words),
        "agent_thought_chunk" => speaker.thinking(words),
        "tool_call" => {
            let (name, input) = shown(update);
            speaker.tool_started(id, &name, input);
            heard.open.insert(id.into());
        }
        "tool_call_update" => {}
        _ => return,
    }
    let ended = match update["status"].as_str() {
        Some("completed") => true,
        Some("failed") => false,
        _ => return,
    };
    if heard.open.remove(id) {
        speaker.tool_finished(id, ended, &output_of(update));
    }
}

/// A tool call as Catbot shows it: named like Claude's tools where its kind says what it is.
pub fn shown(call: &Value) -> (String, Value) {
    let title = call["title"].as_str().unwrap_or("tool");
    let name = match call["kind"].as_str() {
        Some("execute") => "Bash",
        Some("edit") => "Edit",
        Some("read") => "Read",
        Some("delete") => "Delete",
        Some("search") => "Search",
        Some("fetch") => "Fetch",
        _ => title,
    };
    let mut input = if call["rawInput"].is_object() { call["rawInput"].clone() } else { json!({}) };
    if input["command"].is_null() && input["file_path"].is_null() && input["path"].is_null() {
        match call["locations"][0]["path"].as_str() {
            Some(path) => input["file_path"] = json!(path),
            None => input["description"] = json!(title),
        }
    }
    (name.to_string(), input)
}

fn output_of(update: &Value) -> String {
    let words: Vec<&str> = update["content"].as_array().into_iter().flatten().filter_map(|i| i["content"]["text"].as_str().or(i["text"].as_str())).collect();
    match &update["rawOutput"] {
        raw if words.is_empty() && !raw.is_null() => raw.as_str().map(str::to_string).unwrap_or_else(|| raw.to_string()),
        _ => words.join("\n"),
    }
}
