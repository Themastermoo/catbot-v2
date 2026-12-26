//! One answer from a model, put together from its stream, and the ways a request can fail.

use std::collections::BTreeMap;
use std::time::Duration;

use engine_kit::{Speaker, StreamLines};
use engine_port::EngineUsage;
use futures_util::StreamExt;
use serde_json::Value;

use crate::ApiEngine;
use crate::converse::MOST_ANSWER;

/// The most bytes read for one answer: words, thinking and what the API wraps them in.
const MOST_STREAM: usize = 64 * 1024 * 1024;

#[derive(Debug, Default, Clone, PartialEq)]
pub struct Call {
    pub id: String,
    pub name: String,
    /// JSON, as text: it comes in parts.
    pub arguments: String,
}

#[derive(Debug, Default)]
pub struct Round {
    pub text: String,
    pub calls: BTreeMap<u64, Call>,
    pub usage: Option<EngineUsage>,
    pub cost: Option<f64>,
    /// Why it ended: `stop`, `tool_calls`, `length`; `cut` when the stream broke.
    pub finish: Option<String>,
    pub done: bool,
}

/// Where a round's words go while they come.
pub struct Sink<'a> {
    pub speaker: &'a Speaker,
    /// The answer goes on from the middle of a sentence.
    pub midway: bool,
}

impl Sink<'_> {
    pub fn text(&self, round: &mut Round, words: &str) {
        round.text.push_str(words);
        self.speaker.delta(words);
    }
    pub fn thinking(&self, words: &str) {
        if self.midway { self.speaker.thinking_midway(words) } else { self.speaker.thinking(words) }
    }
}

#[derive(Debug)]
pub enum Failure {
    NoTools,
    NoUsageOption,
    NoPictures,
    NoThinking,
    /// The answer stopped partway, with what came before.
    Cut { partial: Box<Round>, why: String },
    /// Not reached, or it failed on its side.
    Down(String),
    TooLong { holds: Option<u64>, why: String },
    Key(String),
    Limit(String),
    Other(String),
}

/// What this request may ask for: an API that refuses one is asked again without it.
#[derive(Debug, Clone, Copy)]
pub struct Allowed {
    pub tools: bool,
    pub usage: bool,
    pub pictures: bool,
    pub thinking: bool,
}

/// Reads an answer's stream, a line at a time, through the protocol's own `apply`.
pub async fn read(
    engine: &ApiEngine,
    response: reqwest::Response,
    sink: &Sink<'_>,
    apply: impl Fn(&str, &mut Round, &Sink<'_>) -> Result<(), String>,
) -> Result<Round, Failure> {
    let mut round = Round::default();
    let mut stream = response.bytes_stream();
    let mut lines = StreamLines::default();
    let mut heard = 0;
    while let Some(chunk) = stream.next().await {
        let chunk = match chunk {
            Ok(chunk) => chunk,
            Err(e) if e.is_timeout() => return Err(Failure::Cut { partial: Box::new(round), why: went_quiet(engine, true) }),
            Err(_) => return Err(Failure::Cut { partial: Box::new(round), why: format!("{} stopped answering partway: the connection broke.", engine.name) }),
        };
        heard += chunk.len();
        // A model that never ends (it repeats itself, or thinks in circles) is let go.
        if round.text.len() >= MOST_ANSWER || heard > MOST_STREAM {
            round.finish = Some("length".into());
            return Ok(round);
        }
        for line in lines.push(&chunk) {
            apply(String::from_utf8_lossy(&line).trim(), &mut round, sink).map_err(|said| refused_midway(engine, &said))?;
            if round.done {
                return Ok(round);
            }
        }
    }
    if let Some(tail) = lines.finish() {
        apply(String::from_utf8_lossy(&tail).trim(), &mut round, sink).map_err(|said| refused_midway(engine, &said))?;
    }
    // It ended without saying why: it was cut.
    if round.finish.is_none() && !round.done {
        return Err(Failure::Cut { partial: Box::new(round), why: format!("{} stopped answering partway.", engine.name) });
    }
    Ok(round)
}

/// An error inside a stream that began well.
fn refused_midway(engine: &ApiEngine, said: &str) -> Failure {
    let words = format!("{} stopped with an error: {said}", engine.name);
    let lower = said.to_lowercase();
    if ["rate limit", "rate_limit", "quota", "credit"].iter().any(|w| lower.contains(w)) {
        Failure::Limit(words)
    } else if ["overloaded", "internal", "unavailable", "timeout"].iter().any(|w| lower.contains(w)) {
        Failure::Down(words)
    } else {
        Failure::Other(words)
    }
}

/// What a refused request means.
pub async fn refusal(engine: &ApiEngine, model: &str, response: reqwest::Response, sent: Allowed) -> Failure {
    let status = response.status();
    let retry_after = response.headers().get("retry-after").and_then(|v| v.to_str().ok()).and_then(|v| v.parse::<u64>().ok());
    let text = response.text().await.unwrap_or_default();
    let said = serde_json::from_str::<Value>(&text)
        .ok()
        .and_then(|v| v["error"]["message"].as_str().or(v["error"].as_str()).or(v["message"].as_str()).map(str::to_string))
        .unwrap_or(text);
    let said: String = said.chars().take(400).collect();
    let (name, lower, code) = (&engine.name, said.to_lowercase(), status.as_u16());
    if code == 400 && sent.usage && lower.contains("stream_options") {
        return Failure::NoUsageOption;
    }
    if sent.thinking && code == 400 && ["reasoning", "think"].iter().any(|w| lower.contains(w)) {
        return Failure::NoThinking;
    }
    if sent.pictures && matches!(code, 400 | 415 | 422 | 500) && ["image", "vision", "picture", "multimodal", "multi-modal"].iter().any(|w| lower.contains(w)) {
        return Failure::NoPictures;
    }
    if let Some(holds) = too_long(&said) {
        return Failure::TooLong { holds, why: format!("This chat is longer than {model} can hold ({said}).") };
    }
    if sent.tools && code == 400 && lower.contains("tool") && ["support", "not allowed", "unavailable"].iter().any(|w| lower.contains(w)) {
        return Failure::NoTools;
    }
    match code {
        401 | 403 => Failure::Key(format!("{name} turned the key away ({status}): {said} Check its key in Settings › AI.")),
        404 => Failure::Other(format!("{name} doesn't know the model {model} ({said}). Pick another in the bot's settings.")),
        402 | 429 => {
            let again = retry_after.map(|s| format!(" Try again in {s} seconds.")).unwrap_or_default();
            Failure::Limit(format!("{name} says to slow down or that the account is out of credit: {said}{again}"))
        }
        500..=599 => Failure::Down(format!("{name} answered {status}: {said}")),
        _ => Failure::Other(format!("{name} answered {status}: {said}")),
    }
}

/// Why a request got no answer at all.
pub fn unreached(engine: &ApiEngine, err: &reqwest::Error) -> Failure {
    Failure::Down(if err.is_timeout() && !err.is_connect() {
        went_quiet(engine, false)
    } else if engine.local {
        format!("Couldn't reach {} at {}. Is it running on this computer?", engine.name, engine.url)
    } else {
        format!("Couldn't reach {}. Check the internet connection.", engine.name)
    })
}

fn went_quiet(engine: &ApiEngine, partway: bool) -> String {
    let quiet = engine.quiet().unwrap_or(Duration::ZERO).as_secs();
    let long = if quiet >= 120 { format!("{} minutes", quiet / 60) } else { format!("{quiet} seconds") };
    let when = if partway { "partway through its answer" } else { "before it started answering" };
    let next = if engine.local { "The model is slow: one that fits on the graphics card answers much faster." } else { "Try again in a moment." };
    format!("{} went quiet for {long} {when}, so Catbot stopped waiting. {next}", engine.name)
}

/// Whether a refusal says the chat is longer than the model holds, and how much it holds.
pub fn too_long(said: &str) -> Option<Option<u64>> {
    let lower = said.to_lowercase();
    let about_room = ["context length", "context window", "context size", "maximum context", "max context", "n_ctx", "num_ctx"].iter().any(|w| lower.contains(w));
    let too = ["exceed", "too long", "too large", "longer than", "overflow", "only", "greater than", "more than"].iter().any(|w| lower.contains(w));
    if !(about_room && too) && !lower.contains("prompt is too long") {
        return None;
    }
    // The smallest number that isn't how far over ("by 642 tokens").
    let words: Vec<&str> = lower.split(|c: char| !c.is_ascii_alphanumeric()).filter(|w| !w.is_empty()).collect();
    let numbers = words.iter().enumerate().filter(|(i, _)| *i == 0 || words[i - 1] != "by").filter_map(|(_, w)| w.parse::<u64>().ok()).filter(|n| *n >= 256);
    Some(numbers.min())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_chat_that_is_too_long_is_told_apart() {
        assert_eq!(too_long("requested 8834 tokens, which exceeds the context length of 8192"), Some(Some(8192)));
        assert_eq!(too_long("the input length exceeds the context length"), Some(None));
        assert_eq!(too_long("This model's maximum context length is 8192 tokens, you requested 9000 (exceeded by 808)"), Some(Some(8192)));
        assert_eq!(too_long("tool calls aren't supported"), None);
    }
}
