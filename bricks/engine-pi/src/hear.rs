//! What Pi says, a JSON record a line, and the answers to its extension's questions.

use std::sync::Arc;

use engine_kit::{Asker, Decision, Speaker};
use engine_port::EngineUsage;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{ChildStdin, ChildStdout};
use tokio::sync::Mutex;

pub const PROMPT: &str = "catbot-prompt";
/// The title Catbot's extension asks under, so another's question isn't taken for it.
const ASKS: &str = "catbot-approval";

/// Pi's input, closed when the turn is over even while a question still holds it.
#[derive(Clone)]
pub struct Input(Arc<Mutex<Option<ChildStdin>>>);

impl Input {
    pub fn new(stdin: ChildStdin) -> Self {
        Self(Arc::new(Mutex::new(Some(stdin))))
    }
    pub async fn send(&self, record: Value) -> Result<(), String> {
        let mut held = self.0.lock().await;
        let pipe = held.as_mut().ok_or("Pi stopped listening")?;
        pipe.write_all(format!("{record}\n").as_bytes()).await.map_err(|e| format!("Pi stopped listening ({e})"))
    }
    pub async fn close(&self) {
        self.0.lock().await.take();
    }
}

#[derive(Debug, Default)]
pub struct Heard {
    pub usage: Option<EngineUsage>,
    pub errors: Vec<String>,
    pub stop: Option<String>,
}

/// Reads Pi until it settles.
pub async fn listen(stdout: ChildStdout, input: &Input, speaker: &Speaker, asker: &Asker, heard: &mut Heard) -> Result<(), String> {
    let mut reader = BufReader::new(stdout);
    let mut line = Vec::new();
    let mut open = tokio::task::JoinSet::new();
    loop {
        line.clear();
        if reader.read_until(b'\n', &mut line).await.map_err(|e| e.to_string())? == 0 {
            return Err("it stopped before it finished".into());
        }
        while open.try_join_next().is_some() {}
        let Ok(record) = serde_json::from_slice::<Value>(&line) else { continue };
        let id = record["toolCallId"].as_str().unwrap_or("tool");
        match record["type"].as_str().unwrap_or_default() {
            "response" if record["id"] == PROMPT => {
                if record["success"] == false {
                    return Err(record["error"].as_str().unwrap_or("it refused the message").to_string());
                }
                if record["data"]["disposition"] == "handled" {
                    return Ok(());
                }
            }
            "agent_settled" if record["aborted"] == true => return Err("it was stopped".into()),
            "agent_settled" => return Ok(()),
            "message_update" => {
                let update = &record["assistantMessageEvent"];
                let delta = update["delta"].as_str().unwrap_or_default();
                match update["type"].as_str() {
                    Some("text_delta") => speaker.delta(delta),
                    Some("thinking_delta") => speaker.thinking(delta),
                    _ => {}
                }
            }
            "message_end" if record["message"]["role"] == "assistant" => message_end(&record["message"], speaker, heard),
            "auto_retry_end" if record["success"] == false => heard.errors.extend(record["finalError"].as_str().map(str::to_string)),
            "tool_execution_start" => {
                let (name, input) = shown(record["toolName"].as_str().unwrap_or("tool"), &record["args"]);
                speaker.tool_started(id, &name, input);
            }
            "tool_execution_end" => {
                let words: Vec<&str> = record["result"]["content"].as_array().into_iter().flatten().filter_map(|c| c["text"].as_str()).collect();
                speaker.tool_finished(id, record["isError"] != true, &words.join("\n"));
            }
            "extension_ui_request" => {
                let (input, asker) = (input.clone(), asker.clone());
                open.spawn(async move { answer(&record, &input, &asker).await });
            }
            _ => {}
        }
    }
}

fn message_end(message: &Value, speaker: &Speaker, heard: &mut Heard) {
    let text: String = message["content"].as_array().into_iter().flatten().filter(|c| c["type"] == "text").filter_map(|c| c["text"].as_str()).collect();
    speaker.whole(&text);
    let usage = &message["usage"];
    if usage.is_object() {
        let count = |key: &str| usage[key].as_u64().unwrap_or(0) as u32;
        heard.usage.get_or_insert_default().add(EngineUsage {
            prompt_tokens: count("input") + count("cacheRead") + count("cacheWrite"),
            cached_prompt_tokens: count("cacheRead"),
            completion_tokens: count("output"),
            estimated: false,
        });
    }
    heard.stop = message["stopReason"].as_str().map(str::to_string);
    if heard.stop.as_deref() == Some("error") {
        heard.errors.extend(message["errorMessage"].as_str().map(str::to_string));
    }
}

/// Catbot's own approvals go to the person. Any other extension's question is let go: nobody is
/// at a terminal.
async fn answer(record: &Value, input: &Input, asker: &Asker) {
    let id = &record["id"];
    let reply = match record["method"].as_str() {
        Some("confirm") if record["title"] == ASKS => {
            let asked: Value = serde_json::from_str(record["message"].as_str().unwrap_or("{}")).unwrap_or_default();
            let (tool, step) = shown(asked["tool"].as_str().unwrap_or("tool"), &asked["input"]);
            // The person sees all of it: a file's new words, not only its name.
            let mut all = if asked["input"].is_object() { asked["input"].clone() } else { json!({}) };
            for (key, value) in step.as_object().into_iter().flatten() {
                all[key.as_str()] = value.clone();
            }
            json!({ "type": "extension_ui_response", "id": id, "confirmed": asker.ask(&tool, &all).await == Decision::Allow })
        }
        Some("select" | "confirm" | "input" | "editor") => json!({ "type": "extension_ui_response", "id": id, "cancelled": true }),
        _ => return,
    };
    let _ = input.send(reply).await;
}

/// A tool call as Catbot shows it, named like Claude's tools.
fn shown(tool: &str, args: &Value) -> (String, Value) {
    let path = args["path"].as_str().or(args["file_path"].as_str());
    let with_path = |name: &str| match path {
        Some(p) => (name.to_string(), json!({ "file_path": p })),
        None => (name.to_string(), json!({ "description": args.to_string() })),
    };
    match tool {
        "bash" => ("Bash".into(), json!({ "command": args["command"] })),
        "read" => with_path("Read"),
        "edit" => with_path("Edit"),
        "write" => with_path("Write"),
        "ls" => with_path("List"),
        "grep" | "find" => ("Search".into(), json!({ "pattern": args["pattern"].as_str().or(args["query"].as_str()).unwrap_or_default() })),
        other => (other.strip_prefix("mcp__catbot__").unwrap_or(other).to_string(), if args.is_object() { args.clone() } else { json!({}) }),
    }
}
