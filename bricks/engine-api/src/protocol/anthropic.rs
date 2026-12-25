//! Anthropic's own `/messages`.

use engine_port::{EngineMessage, EngineUsage};
use serde_json::{Value, json};

use super::{NO_PICTURE, Request, base64_of};
use crate::round::{Failure, Round, Sink, read, refusal, unreached};

const VERSION: &str = "2023-06-01";
/// This API must be told a limit.
const MOST_TOKENS: u32 = 16_000;

pub async fn ask(request: &Request<'_>, sink: &Sink<'_>) -> Result<Round, Failure> {
    let (engine, turn) = (request.engine, request.turn);
    let mut body = json!({ "model": turn.model, "max_tokens": turn.max_tokens.unwrap_or(MOST_TOKENS), "messages": messages(request), "stream": true });
    if !turn.instructions.trim().is_empty() {
        body["system"] = json!(turn.instructions);
    }
    if request.allowed.tools {
        body["tools"] = turn.tools.iter().map(|t| json!({ "name": t.name, "description": t.description, "input_schema": t.parameters })).collect();
    }
    let post = request.client.post(format!("{}/messages", engine.url.trim_end_matches('/'))).header("anthropic-version", VERSION).json(&body);
    let response = post.header("x-api-key", engine.key.as_deref().unwrap_or_default()).send().await.map_err(|e| unreached(engine, &e))?;
    if !response.status().is_success() {
        return Err(refusal(engine, &turn.model, response, request.allowed).await);
    }
    read(engine, response, sink, apply).await
}

fn messages(request: &Request<'_>) -> Vec<Value> {
    let mut out: Vec<Value> = Vec::new();
    let mut push = |role: &str, blocks: Vec<Value>| {
        if blocks.is_empty() {
            return;
        }
        // Every result of one step must be in the one message after it.
        match out.last_mut() {
            Some(last) if last["role"] == role => last["content"].as_array_mut().expect("made here").extend(blocks),
            _ => out.push(json!({ "role": role, "content": blocks })),
        }
    };
    // It refuses an empty text.
    let words = |text: &str| (!text.trim().is_empty()).then(|| json!({ "type": "text", "text": text.trim_end() }));
    for (at, message) in request.messages.iter().enumerate() {
        match message {
            EngineMessage::User { text } => {
                let mut blocks: Vec<Value> = Vec::new();
                if request.pictures(at) {
                    blocks.extend(request.turn.images.iter().map(|i| match request.allowed.pictures {
                        true => json!({ "type": "image", "source": { "type": "base64", "media_type": i.mime, "data": base64_of(&i.bytes) } }),
                        false => json!({ "type": "text", "text": NO_PICTURE }),
                    }));
                }
                blocks.extend(words(text));
                push("user", blocks);
            }
            EngineMessage::Assistant { text, tool_calls } => {
                let mut blocks: Vec<Value> = words(text).into_iter().collect();
                blocks.extend(tool_calls.iter().map(|c| json!({ "type": "tool_use", "id": c.id, "name": c.name, "input": if c.arguments.is_object() { c.arguments.clone() } else { json!({}) } })));
                push("assistant", blocks);
            }
            EngineMessage::ToolResult { call_id, ok, text, .. } => push("user", vec![json!({ "type": "tool_result", "tool_use_id": call_id, "content": text, "is_error": !ok })]),
        }
    }
    out
}

fn apply(line: &str, round: &mut Round, sink: &Sink<'_>) -> Result<(), String> {
    let Some(data) = line.strip_prefix("data:").map(str::trim) else { return Ok(()) };
    let Ok(event) = serde_json::from_str::<Value>(data) else { return Ok(()) };
    let count = |v: &Value| v.as_u64().unwrap_or(0) as u32;
    match event["type"].as_str().unwrap_or_default() {
        "message_start" => {
            let usage = &event["message"]["usage"];
            let cached = count(&usage["cache_read_input_tokens"]);
            round.usage = Some(EngineUsage {
                prompt_tokens: count(&usage["input_tokens"]) + cached + count(&usage["cache_creation_input_tokens"]),
                cached_prompt_tokens: cached,
                completion_tokens: count(&usage["output_tokens"]),
                estimated: false,
            });
        }
        "content_block_start" if event["content_block"]["type"] == "tool_use" => {
            let call = round.calls.entry(event["index"].as_u64().unwrap_or(0)).or_default();
            call.id = event["content_block"]["id"].as_str().unwrap_or("call").to_string();
            call.name = event["content_block"]["name"].as_str().unwrap_or_default().to_string();
        }
        "content_block_delta" => {
            let delta = &event["delta"];
            match delta["type"].as_str().unwrap_or_default() {
                "text_delta" => sink.text(round, delta["text"].as_str().unwrap_or_default()),
                "thinking_delta" => sink.thinking(delta["thinking"].as_str().unwrap_or_default()),
                "input_json_delta" => {
                    let call = round.calls.entry(event["index"].as_u64().unwrap_or(0)).or_default();
                    call.arguments.push_str(delta["partial_json"].as_str().unwrap_or_default());
                }
                _ => {}
            }
        }
        "message_delta" => {
            if let Some(why) = event["delta"]["stop_reason"].as_str() {
                round.finish = Some(if why == "max_tokens" { "length" } else { why }.to_string());
            }
            if let (Some(usage), Some(out)) = (round.usage.as_mut(), event["usage"]["output_tokens"].as_u64()) {
                usage.completion_tokens = out as u32;
            }
        }
        "message_stop" => round.done = true,
        "error" => {
            let error = &event["error"];
            return Err(format!("{} ({})", error["message"].as_str().unwrap_or("it gave no reason"), error["type"].as_str().unwrap_or("error")));
        }
        _ => {}
    }
    Ok(())
}
