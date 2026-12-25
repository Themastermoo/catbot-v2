//! What Claude Code says, a JSON line at a time.

use engine_kit::Speaker;
use engine_port::{ContextFill, EngineUsage};
use serde_json::{Value, json};

#[derive(Debug, Default)]
pub struct Heard {
    pub session: Option<String>,
    pub model: Option<String>,
    pub ok: bool,
    pub result: Option<String>,
    /// How many answers it finished: one, and one for each steer that came too late for it.
    pub results: usize,
    pub errors: Vec<String>,
    /// What kind of failure a result without words was.
    pub failed_as: Option<String>,
    pub usage: Option<EngineUsage>,
    pub context: ContextFill,
    pub stop_reason: Option<String>,
    pub cost_usd: Option<f64>,
}

impl Heard {
    /// Why it failed: its own words first, then its error output.
    pub fn why(&self, stderr: &str) -> String {
        if !self.errors.is_empty() {
            return self.errors.join("; ");
        }
        let said = self.result.as_deref().map(str::trim).filter(|r| !r.is_empty());
        let tail = Some(stderr.trim()).filter(|t| !t.is_empty());
        match said.or(tail).map(str::to_string).or_else(|| self.failed_as.clone()) {
            Some(why) => why,
            None => "Claude Code stopped without finishing the turn".into(),
        }
    }
}

fn string(v: &Value) -> Option<String> {
    v.as_str().map(str::to_string)
}

fn usage_of(usage: &Value) -> EngineUsage {
    let count = |key: &str| usage[key].as_u64().unwrap_or(0).min(u64::from(u32::MAX)) as u32;
    let cached = count("cache_read_input_tokens");
    EngineUsage {
        prompt_tokens: count("input_tokens").saturating_add(cached).saturating_add(count("cache_creation_input_tokens")),
        cached_prompt_tokens: cached,
        completion_tokens: count("output_tokens"),
        estimated: false,
    }
}

pub fn line(line: &str, heard: &mut Heard, speaker: &Speaker) {
    let Ok(o) = serde_json::from_str::<Value>(line) else { return };
    // A helper bot of Claude's own: its steps are shown, its words aren't part of the reply.
    let main = o["parent_tool_use_id"].is_null();
    match o["type"].as_str() {
        Some("system") if o["subtype"] == "init" => {
            heard.session = string(&o["session_id"]).or(heard.session.take());
            heard.model = string(&o["model"]);
            let failed = o["mcp_servers"].as_array().into_iter().flatten().any(|m| m["status"] == "failed" && m["name"] == engine_bridge::SERVER_NAME);
            if failed {
                speaker.notice("Catbot's tools didn't start for this turn, so it goes on without them: no pages, no connected apps, and a step that needs a yes is refused.");
            }
        }
        Some("stream_event") if main && o["event"]["type"] == "content_block_delta" => {
            let delta = &o["event"]["delta"];
            match delta["type"].as_str() {
                Some("text_delta") => speaker.delta(delta["text"].as_str().unwrap_or_default()),
                Some("thinking_delta") => speaker.thinking(delta["thinking"].as_str().unwrap_or_default()),
                _ => {}
            }
        }
        Some("assistant") => assistant(&o, main, heard, speaker),
        // With a replay it is our own message coming back.
        Some("user") if o["isReplay"] != true => {
            for block in o["message"]["content"].as_array().into_iter().flatten().filter(|b| b["type"] == "tool_result") {
                speaker.tool_finished(block["tool_use_id"].as_str().unwrap_or_default(), block["is_error"] != true, &output_of(&block["content"]));
            }
        }
        Some("result") => result(&o, heard),
        _ => {}
    }
}

fn assistant(o: &Value, main: bool, heard: &mut Heard, speaker: &Speaker) {
    let content = o["message"]["content"].as_array().map(Vec::as_slice).unwrap_or_default();
    // Signed out, out of usage, or the API failed: it says so as if the bot had spoken.
    if o["is_api_error_message"] == true || o["error"].is_string() {
        let words: String = content.iter().filter_map(|b| b["text"].as_str()).collect();
        heard.errors.push(if words.trim().is_empty() { string(&o["error"]).unwrap_or_else(|| "API error".into()) } else { words });
        return;
    }
    if main && o["message"]["usage"]["input_tokens"].is_u64() {
        heard.context.used_tokens = Some(usage_of(&o["message"]["usage"]).prompt_tokens);
    }
    for block in content {
        match block["type"].as_str() {
            Some("text") if main => speaker.whole(block["text"].as_str().unwrap_or_default()),
            Some("tool_use") => {
                let input = if block["input"].is_object() { block["input"].clone() } else { json!({}) };
                speaker.tool_started(block["id"].as_str().unwrap_or("tool"), block["name"].as_str().unwrap_or("tool"), input);
            }
            _ => {}
        }
    }
}

fn result(o: &Value, heard: &mut Heard) {
    heard.results += 1;
    heard.ok = o["is_error"] != true;
    heard.session = string(&o["session_id"]).or(heard.session.take());
    heard.result = string(&o["result"]);
    heard.cost_usd = o["total_cost_usd"].as_f64();
    heard.stop_reason = string(&o["terminal_reason"]).or_else(|| string(&o["stop_reason"]));
    if o["usage"].is_object() {
        heard.usage.get_or_insert_default().add(usage_of(&o["usage"]));
    }
    if let Some(window) = o["modelUsage"].as_object().and_then(|all| all.values().filter_map(|m| m["contextWindow"].as_u64()).max()) {
        heard.context.limit_tokens = Some(window as u32);
    }
    if heard.ok {
        return;
    }
    if heard.result.as_deref().is_none_or(|r| r.trim().is_empty()) {
        let said = o["errors"].as_array().into_iter().flatten().filter_map(|e| e.as_str().or(e["message"].as_str())).map(str::trim).filter(|e| !e.is_empty());
        heard.errors.extend(said.map(str::to_string));
    }
    heard.failed_as = o["subtype"].as_str().filter(|s| s.starts_with("error")).map(|kind| match kind {
        "error_max_turns" => "Claude Code reached the most steps it takes in one turn".to_string(),
        "error_max_budget_usd" => "Claude Code reached its spending cap for the turn".to_string(),
        other => format!("Claude Code ended the turn with {other}, and gave no details"),
    });
}

fn output_of(content: &Value) -> String {
    match content {
        Value::String(text) => text.clone(),
        Value::Array(parts) => parts
            .iter()
            .map(|p| match p["type"].as_str() {
                Some("text") => p["text"].as_str().unwrap_or_default().to_string(),
                other => format!("[{}]", other.unwrap_or("something")),
            })
            .collect::<Vec<_>>()
            .join("\n"),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}
