//! The models an API lists, for the picker.

use std::time::Duration;

use serde_json::Value;

use crate::{ApiEngine, ApiKind};

/// Chat models only, as best their names tell: `(id, label)`.
pub async fn models(engine: &ApiEngine) -> Result<Vec<(String, String)>, String> {
    let url = engine.url.trim_end_matches('/');
    let mut get = match engine.kind {
        ApiKind::Ollama => engine.client().get(format!("{}/api/tags", url.trim_end_matches("/v1"))),
        ApiKind::OpenAi => engine.client().get(format!("{url}/models")),
        ApiKind::Anthropic => engine.client().get(format!("{url}/models?limit=1000")).header("anthropic-version", "2023-06-01"),
    };
    if let Some(key) = &engine.key {
        get = if engine.kind == ApiKind::Anthropic { get.header("x-api-key", key) } else { get.bearer_auth(key) };
    }
    let answer = get.timeout(Duration::from_secs(15)).send().await.map_err(|_| format!("Couldn't reach {}.", engine.name))?;
    let status = answer.status();
    let body: Value = answer.json().await.map_err(|_| format!("{} gave a list Catbot can't read ({status}).", engine.name))?;
    if !status.is_success() {
        return Err(engine.clean(body["error"]["message"].as_str().or(body["error"].as_str()).unwrap_or("the API refused")));
    }
    let not_chat = ["embed", "whisper", "tts", "dall-e", "image", "moderation", "audio", "transcribe", "realtime", "guard", "rerank"];
    let listed = body["data"].as_array().or(body["models"].as_array()).cloned().unwrap_or_default();
    let mut found: Vec<(String, String)> = listed
        .iter()
        .filter_map(|m| {
            let id = m["id"].as_str().or(m["name"].as_str())?;
            let label = m["display_name"].as_str().or(m["name"].as_str()).unwrap_or(id);
            Some((id.to_string(), label.to_string()))
        })
        // `catbot/…` are copies V1 made of the person's Ollama models, with a longer context.
        .filter(|(id, _)| !not_chat.iter().any(|w| id.to_lowercase().contains(w)) && !id.starts_with("catbot/"))
        .collect();
    found.sort();
    Ok(found)
}
