//! `/chat/completions`: OpenAI, xAI, Groq, Mistral, Cerebras, DeepSeek, OpenRouter, MiniMax,
//! Gemini's own copy of it, and LM Studio.

use engine_port::{EngineMessage, EngineUsage};
use serde_json::{Value, json};

use super::{NO_PICTURE, Request, base64_of};
use crate::round::{Failure, Round, Sink, read, refusal, unreached};

pub async fn ask(request: &Request<'_>, sink: &Sink<'_>) -> Result<Round, Failure> {
    let (engine, turn) = (request.engine, request.turn);
    let mut post = request.client.post(format!("{}/chat/completions", engine.url.trim_end_matches('/'))).json(&body(request));
    if let Some(key) = &engine.key {
        post = post.bearer_auth(key);
    }
    let response = post.send().await.map_err(|e| unreached(engine, &e))?;
    if !response.status().is_success() {
        return Err(refusal(engine, &turn.model, response, request.allowed).await);
    }
    read(engine, response, sink, apply).await
}

fn body(request: &Request<'_>) -> Value {
    let turn = request.turn;
    let mut body = json!({ "model": turn.model, "messages": messages(request), "stream": true });
    if request.allowed.thinking
        && let Some(effort) = turn.effort.as_deref()
    {
        // Off is "none"; On is the model's own way, so nothing is sent.
        match effort {
            "on" => {}
            "off" => body["reasoning_effort"] = json!("none"),
            other => body["reasoning_effort"] = json!(other),
        }
    }
    if let Some(most) = turn.max_tokens {
        // OpenAI's newer models refuse the older name.
        let name = if request.engine.id == "openai" { "max_completion_tokens" } else { "max_tokens" };
        body[name] = json!(most);
    }
    if request.allowed.usage {
        body["stream_options"] = json!({ "include_usage": true });
    }
    if request.allowed.tools {
        body["tools"] = turn.tools.iter().map(|t| json!({ "type": "function", "function": { "name": t.name, "description": t.description, "parameters": t.parameters } })).collect();
    }
    body
}

fn messages(request: &Request<'_>) -> Vec<Value> {
    let turn = request.turn;
    let mut out = Vec::new();
    if !turn.instructions.trim().is_empty() {
        out.push(json!({ "role": "system", "content": turn.instructions }));
    }
    for (at, message) in request.messages.iter().enumerate() {
        out.push(match message {
            EngineMessage::User { text } if request.pictures(at) => {
                let mut parts = vec![json!({ "type": "text", "text": text })];
                parts.extend(turn.images.iter().map(|i| match request.allowed.pictures {
                    true => json!({ "type": "image_url", "image_url": { "url": format!("data:{};base64,{}", i.mime, base64_of(&i.bytes)) } }),
                    false => json!({ "type": "text", "text": NO_PICTURE }),
                }));
                json!({ "role": "user", "content": parts })
            }
            EngineMessage::User { text } => json!({ "role": "user", "content": text }),
            EngineMessage::Assistant { text, tool_calls } => {
                let mut said = json!({ "role": "assistant", "content": text });
                if !tool_calls.is_empty() {
                    said["tool_calls"] = tool_calls.iter().map(|c| json!({ "id": c.id, "type": "function", "function": { "name": c.name, "arguments": c.arguments.to_string() } })).collect();
                }
                said
            }
            EngineMessage::ToolResult { call_id, text, .. } => json!({ "role": "tool", "tool_call_id": call_id, "content": text }),
        });
    }
    out
}

/// One line of the event stream.
fn apply(line: &str, round: &mut Round, sink: &Sink<'_>) -> Result<(), String> {
    let Some(data) = line.strip_prefix("data:").map(str::trim) else { return Ok(()) };
    if data == "[DONE]" {
        round.done = true;
        return Ok(());
    }
    let Ok(chunk) = serde_json::from_str::<Value>(data) else { return Ok(()) };
    let error = &chunk["error"];
    if !error.is_null() && chunk["choices"].as_array().is_none_or(Vec::is_empty) {
        return Err(error["message"].as_str().or(error.as_str()).map(str::to_string).unwrap_or_else(|| error.to_string()));
    }
    let count = |v: &Value| v.as_u64().unwrap_or(0) as u32;
    let usage = &chunk["usage"];
    if usage["prompt_tokens"].is_u64() || usage["completion_tokens"].is_u64() {
        round.usage = Some(EngineUsage {
            prompt_tokens: count(&usage["prompt_tokens"]),
            cached_prompt_tokens: count(&usage["prompt_tokens_details"]["cached_tokens"]),
            completion_tokens: count(&usage["completion_tokens"]),
            estimated: false,
        });
        round.cost = usage["cost"].as_f64();
    }
    let choice = &chunk["choices"][0];
    if let Some(why) = choice["finish_reason"].as_str().filter(|w| !w.is_empty()) {
        round.finish = Some(why.to_string());
    }
    let delta = &choice["delta"];
    if let Some(words) = delta["reasoning_content"].as_str().or(delta["reasoning"].as_str()) {
        sink.thinking(words);
    }
    if let Some(words) = delta["content"].as_str() {
        sink.text(round, words);
    }
    for (n, piece) in delta["tool_calls"].as_array().into_iter().flatten().enumerate() {
        add_piece(n, piece, round);
    }
    Ok(())
}

/// A part of a tool call. Some APIs number them; others only name a new one by its id.
fn add_piece(n: usize, piece: &Value, round: &mut Round) {
    let id = piece["id"].as_str().filter(|id| !id.is_empty());
    let last = round.calls.keys().next_back().copied();
    let index = piece["index"].as_u64().unwrap_or_else(|| match (id, last) {
        (Some(id), _) => round.calls.iter().find(|(_, c)| c.id == id).map(|(k, _)| *k).unwrap_or(last.map_or(0, |k| k + 1)),
        (None, Some(last)) if n == 0 => last,
        _ => n as u64,
    });
    let call = round.calls.entry(index).or_default();
    if let Some(id) = id {
        call.id = id.to_string();
    }
    call.name.push_str(piece["function"]["name"].as_str().unwrap_or_default());
    call.arguments.push_str(piece["function"]["arguments"].as_str().unwrap_or_default());
    if call.id.is_empty() {
        call.id = format!("call-{index}");
    }
}
