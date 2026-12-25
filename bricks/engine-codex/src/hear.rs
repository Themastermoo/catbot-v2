//! What Codex says while it works.

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;

use engine_kit::Speaker;
use engine_port::{ContextFill, EngineUsage};
use serde_json::{Value, json};

#[derive(Debug, Default)]
pub struct Heard {
    /// File changes it means to make: the change's id, and the files it touches.
    pub changes: HashMap<String, Value>,
    open: HashSet<String>,
    pub usage: Option<EngineUsage>,
    pub context: ContextFill,
    /// An error it won't try again after.
    pub problem: Option<String>,
}

/// One of Codex's notifications.
pub fn notice(method: &str, params: &Value, speaker: &Speaker, heard: &Mutex<Heard>) {
    let mut heard = heard.lock().unwrap_or_else(|e| e.into_inner());
    let delta = params["delta"].as_str().unwrap_or_default();
    let item = &params["item"];
    let id = item["id"].as_str().unwrap_or("item");
    match method {
        "item/agentMessage/delta" => speaker.delta(delta),
        "item/reasoning/summaryTextDelta" | "item/reasoning/textDelta" => speaker.thinking(delta),
        "item/started" => {
            if item["type"] == "fileChange" {
                heard.changes.insert(id.into(), item["changes"].clone());
            }
            if let Some((name, input)) = shown(item) {
                heard.open.insert(id.into());
                speaker.tool_started(id, &name, input);
            }
        }
        "item/completed" if item["type"] == "agentMessage" => speaker.whole(item["text"].as_str().unwrap_or_default()),
        "item/completed" if heard.open.remove(id) => {
            let ok = matches!(item["status"].as_str(), Some("completed") | None) && item["exitCode"].as_i64().is_none_or(|c| c == 0) && item["error"].is_null();
            speaker.tool_finished(id, ok, &output_of(item));
        }
        "thread/tokenUsage/updated" => {
            let usage = &params["tokenUsage"];
            let count = |key: &str| usage["last"][key].as_u64().unwrap_or(0) as u32;
            // Each update is one more call to the model; the latest one's input is how full it is.
            heard.usage.get_or_insert_default().add(EngineUsage {
                prompt_tokens: count("inputTokens"),
                cached_prompt_tokens: count("cachedInputTokens"),
                completion_tokens: count("outputTokens"),
                estimated: false,
            });
            heard.context.used_tokens = Some(count("inputTokens")).filter(|t| *t > 0).or(heard.context.used_tokens);
            heard.context.limit_tokens = usage["modelContextWindow"].as_u64().filter(|w| *w > 0).map(|w| w as u32).or(heard.context.limit_tokens);
        }
        "error" if params["willRetry"] != true => heard.problem = Some(params["error"]["message"].as_str().unwrap_or("Codex hit an error").to_string()),
        _ => {}
    }
}

/// The files a change touches, as a question or a step shows them.
pub fn files_of(changes: &Value) -> Vec<String> {
    changes.as_array().into_iter().flatten().filter_map(|c| c["path"].as_str().map(str::to_string)).collect()
}

pub fn change_input(files: &[String]) -> Value {
    match files {
        [one] => json!({ "file_path": one }),
        [] => json!({ "description": "Codex wants to change files" }),
        many => json!({ "description": format!("{} files: {}", many.len(), many.join(", ")) }),
    }
}

/// A step as Catbot shows it, named like Claude's tools where it can be.
fn shown(item: &Value) -> Option<(String, Value)> {
    let arguments = || if item["arguments"].is_object() { item["arguments"].clone() } else { json!({}) };
    Some(match item["type"].as_str()? {
        "commandExecution" => ("Bash".into(), json!({ "command": item["command"] })),
        "fileChange" => ("Edit".into(), change_input(&files_of(&item["changes"]))),
        "mcpToolCall" | "dynamicToolCall" => (item["tool"].as_str().unwrap_or("tool").to_string(), arguments()),
        "webSearch" => ("WebSearch".into(), json!({ "query": item["query"] })),
        "imageView" => ("Read".into(), json!({ "file_path": item["path"] })),
        _ => return None,
    })
}

fn output_of(item: &Value) -> String {
    match item["type"].as_str().unwrap_or_default() {
        "commandExecution" => item["aggregatedOutput"].as_str().unwrap_or_default().to_string(),
        "fileChange" => files_of(&item["changes"]).join("\n"),
        "mcpToolCall" => match item["error"]["message"].as_str() {
            Some(error) => error.to_string(),
            None => item["result"]["content"].as_array().into_iter().flatten().filter_map(|c| c["text"].as_str()).collect::<Vec<_>>().join("\n"),
        },
        _ => String::new(),
    }
}
