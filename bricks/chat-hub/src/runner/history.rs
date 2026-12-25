//! The chat as an AI reads it.
//!
//! Inside the runner, messages are kept in the chat-completions shape, which `context-fit` works
//! on; [`to_engine`] turns them into the port's types for each step.

use engine_port::{EngineMessage, EngineToolCall, TurnImage};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::links::ChatHost;
use crate::queue::QueuedTurn;
use crate::threads::ChatMessage;
use crate::{ChatHubError, SqliteChatHub};

/// The most of a chat that is given to an AI, newest first. Older messages are in the summary.
const MOST_MESSAGES: usize = 200;
/// Pictures bigger than this are given as a file only.
const MOST_PICTURE: u64 = 10 * 1024 * 1024;
const PICTURES: &[&str] = &["image/png", "image/jpeg", "image/gif", "image/webp"];

pub(crate) struct History {
    /// The chat's messages, without instructions, ending with what the bot must answer.
    pub messages: Vec<Value>,
    /// The saved message behind each of them, where there is one.
    pub ids: Vec<Option<i64>>,
    pub images: Vec<TurnImage>,
    /// The newest message before this turn, if any.
    pub newest_before: Option<i64>,
}

/// What this turn is given: the summary, what came after it, and the new message last.
pub(crate) fn read(hub: &SqliteChatHub, host: &dyn ChatHost, turn: &QueuedTurn) -> Result<History, ChatHubError> {
    let summary = hub.summary(turn.thread_id)?;
    let after = summary.as_ref().map_or(0, |(_, through)| *through);
    let waiting: Vec<Uuid> = hub.queue()?.into_iter().filter(|t| t.thread_id == turn.thread_id && t.turn_id != turn.turn_id).map(|t| t.turn_id).collect();
    let mut out = History { messages: Vec::new(), ids: Vec::new(), images: Vec::new(), newest_before: None };
    if let Some((text, _)) = &summary {
        out.messages.push(context_fit::summary_message(text));
        out.ids.push(None);
    }
    for message in hub.messages_after(turn.thread_id, after, MOST_MESSAGES)? {
        // Its own message comes last; one that still waits is not said yet.
        if message.id == turn.message_id || message.turn_id.is_some_and(|t| waiting.contains(&t)) || !matches!(message.role.as_str(), "user" | "assistant") {
            continue;
        }
        out.newest_before = out.newest_before.max(Some(message.id));
        out.messages.push(json!({ "role": message.role, "content": words_of(host, &message) }));
        out.ids.push(Some(message.id));
    }
    let own = hub.get_message(turn.message_id)?;
    let mut text = words_of(host, &own);
    if let Some(command) = host.command(&turn.bot_id, &own.content) {
        text = text.replacen(&own.content, &command, 1);
    }
    let told: Vec<String> = hub.tell_reactions(turn.thread_id)?;
    if !told.is_empty() {
        text.push_str(&format!("\n\n[Since your last turn the person reacted: {}.]", told.join("; ")));
    }
    let undone = hub.tell_undone(turn.thread_id)?;
    if !undone.is_empty() {
        text.push_str(&format!("\n\n[Since your last turn {}.]", undone.join("; and ")));
    }
    out.messages.push(json!({ "role": "user", "content": text }));
    out.ids.push(Some(own.id));
    out.images = own.attachments.iter().filter_map(|a| picture(host, a.asset_id)).collect();
    Ok(out)
}

/// A file of the Asset Bus as a picture for an AI, if it is one that AIs take.
pub(crate) fn picture(host: &dyn ChatHost, asset_id: Uuid) -> Option<TurnImage> {
    let file = host.asset(asset_id).filter(|a| PICTURES.contains(&a.mime.as_str()) && a.bytes <= MOST_PICTURE)?;
    Some(TurnImage { bytes: std::fs::read(&file.path).ok()?.into(), name: file.name, mime: file.mime })
}

/// A message's words, and where its files are.
fn words_of(host: &dyn ChatHost, message: &ChatMessage) -> String {
    let files: Vec<String> = message
        .attachments
        .iter()
        .filter_map(|a| {
            let path = host.asset(a.asset_id)?.path;
            let kind = if a.mime.starts_with("image/") { "a picture" } else { "a file" };
            Some(format!("{} ({kind})", path.display()))
        })
        .collect();
    match files.is_empty() {
        true => message.content.clone(),
        false => format!("{}\n\n[Attached: {}. Open them to read them.]", message.content, files.join(", ")).trim().to_string(),
    }
}

/// The messages after the instructions, as the engine port has them.
pub(crate) fn to_engine(messages: &[Value]) -> Vec<EngineMessage> {
    let mut names = std::collections::HashMap::new();
    messages
        .iter()
        .filter_map(|m| {
            let text = m["content"].as_str().unwrap_or_default().to_string();
            match m["role"].as_str()? {
                "user" => Some(EngineMessage::User { text }),
                "assistant" => {
                    let tool_calls: Vec<EngineToolCall> = m["tool_calls"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .map(|c| {
                            let word = |v: &Value| v.as_str().unwrap_or_default().to_string();
                            let call = EngineToolCall {
                                id: word(&c["id"]),
                                name: word(&c["function"]["name"]),
                                arguments: serde_json::from_str(c["function"]["arguments"].as_str().unwrap_or("{}")).unwrap_or_else(|_| json!({})),
                            };
                            names.insert(call.id.clone(), call.name.clone());
                            call
                        })
                        .collect();
                    Some(EngineMessage::Assistant { text, tool_calls })
                }
                "tool" => {
                    let call_id = m["tool_call_id"].as_str().unwrap_or_default().to_string();
                    Some(EngineMessage::ToolResult { name: names.get(&call_id).cloned().unwrap_or_default(), ok: m["ok"] != false, call_id, text })
                }
                _ => None,
            }
        })
        .collect()
}
