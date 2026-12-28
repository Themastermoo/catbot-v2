//! Ollama's own `/api/chat`: it alone takes how many tokens the model should hold (`num_ctx`).

use std::sync::atomic::{AtomicU64, Ordering};

use engine_port::{EngineMessage, EngineUsage};
use serde_json::{Value, json};

use super::{NO_PICTURE, Request, base64_of};
use crate::round::{Call, Failure, Round, Sink, read, refusal, unreached};

static CALLS: AtomicU64 = AtomicU64::new(1);

pub async fn ask(request: &Request<'_>, sink: &Sink<'_>) -> Result<Round, Failure> {
    let (engine, turn) = (request.engine, request.turn);
    let mut body = json!({ "model": turn.model, "messages": messages(request), "stream": true });
    if let Some(mins) = engine.patience.keep_alive_minutes {
        if mins == u32::MAX {
            body["keep_alive"] = json!(-1);
        } else if mins > 0 {
            body["keep_alive"] = json!(format!("{mins}m"));
        }
    }
    if let Some(room) = turn.max_context {
        body["options"]["num_ctx"] = json!(room);
    }
    if let Some(most) = turn.max_tokens {
        body["options"]["num_predict"] = json!(most);
    }
    if request.allowed.thinking {
        match turn.effort.as_deref() {
            None if engine.patience.default_think_off => body["think"] = json!(false),
            None => {}
            Some("off" | "none") => body["think"] = json!(false),
            Some("on") => body["think"] = json!(true),
            Some(level) => body["think"] = json!(level),
        }
    }
    if request.allowed.tools {
        body["tools"] = turn.tools.iter().map(|t| json!({ "type": "function", "function": { "name": t.name, "description": t.description, "parameters": t.parameters } })).collect();
    }
    // Its address may be saved with the `/v1` of its other door.
    let url = engine.url.trim_end_matches('/').trim_end_matches("/v1");
    let response = request.client.post(format!("{url}/api/chat")).json(&body).send().await.map_err(|e| unreached(engine, &e))?;
    if !response.status().is_success() {
        return Err(refusal(engine, &turn.model, response, request.allowed).await);
    }
    read(engine, response, sink, apply).await
}

fn messages(request: &Request<'_>) -> Vec<Value> {
    let turn = request.turn;
    let mut out = Vec::new();
    if !turn.instructions.trim().is_empty() {
        out.push(json!({ "role": "system", "content": turn.instructions }));
    }
    for (at, message) in request.messages.iter().enumerate() {
        out.push(match message {
            EngineMessage::User { text } if request.pictures(at) => match request.allowed.pictures {
                true => json!({ "role": "user", "content": text, "images": turn.images.iter().map(|i| base64_of(&i.bytes)).collect::<Vec<_>>() }),
                false => json!({ "role": "user", "content": format!("{text}\n\n{NO_PICTURE}") }),
            },
            EngineMessage::User { text } => json!({ "role": "user", "content": text }),
            EngineMessage::Assistant { text, tool_calls } => {
                let mut said = json!({ "role": "assistant", "content": text });
                if !tool_calls.is_empty() {
                    said["tool_calls"] = tool_calls.iter().map(|c| json!({ "function": { "name": c.name, "arguments": c.arguments } })).collect();
                }
                said
            }
            // It matches results by the tool's name and their order.
            EngineMessage::ToolResult { name, text, .. } => json!({ "role": "tool", "tool_name": name, "content": text }),
        });
    }
    out
}

/// One line: a JSON object, the last with `done`.
fn apply(line: &str, round: &mut Round, sink: &Sink<'_>) -> Result<(), String> {
    let Ok(part) = serde_json::from_str::<Value>(line) else { return Ok(()) };
    if let Some(error) = part["error"].as_str() {
        return Err(error.to_string());
    }
    let message = &part["message"];
    sink.thinking(message["thinking"].as_str().unwrap_or_default());
    sink.text(round, message["content"].as_str().unwrap_or_default());
    for call in message["tool_calls"].as_array().into_iter().flatten() {
        let at = round.calls.len() as u64;
        // Its calls have no ids; these must differ between the steps of one turn.
        let id = call["id"].as_str().map(str::to_string).unwrap_or_else(|| format!("call-{}", CALLS.fetch_add(1, Ordering::Relaxed)));
        round.calls.insert(at, Call { id, name: call["function"]["name"].as_str().unwrap_or_default().into(), arguments: call["function"]["arguments"].to_string() });
    }
    if part["done"] == true {
        round.done = true;
        round.finish = Some(part["done_reason"].as_str().unwrap_or("stop").to_string());
        let count = |v: &Value| v.as_u64().unwrap_or(0) as u32;
        round.usage = Some(EngineUsage { prompt_tokens: count(&part["prompt_eval_count"]), completion_tokens: count(&part["eval_count"]), ..EngineUsage::default() });
    }
    Ok(())
}
