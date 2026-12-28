//! One answer, whole: asked again without what the API refuses, carried on when it is cut short,
//! and told to go on when the model stops in the middle of its task.

use std::time::Duration;

use engine_kit::Speaker;
use engine_port::{ContextFill, EngineFailure, EngineMessage, EngineOutcome, EngineToolCall, EngineTurn, EngineUsage, FailureKind};
use serde_json::{Value, json};

use crate::ApiEngine;
use crate::protocol::{Request, ask};
use crate::round::{Allowed, Call, Failure, Round, Sink};

/// How often one answer that was cut short is carried on.
const MOST_CONTINUES: usize = 3;
/// How often a request that failed before anything came back is tried again.
const MOST_RETRIES: u32 = 2;
/// How often a model that stops in the middle of its task is told to go on.
const MOST_NUDGES: usize = 3;
/// How often a tool call that isn't JSON is given back to the model.
const MOST_BROKEN_CALLS: usize = 3;
/// The longest answer, in bytes. A model that babbles on is stopped here, and Continue is offered.
pub(crate) const MOST_ANSWER: usize = 400_000;
const CARRY_ON: &str = "Your last answer was cut off. Carry on exactly where it stopped, mid-sentence if need be, without repeating \
                        anything and without saying that you're carrying on.";
const NUDGE: &str = "You stopped without calling a tool, but the task isn't finished: your last message said what you'd do next. \
                     Do it now by calling the tool. If the task is in fact finished, or you need the person, say so plainly instead.";

pub async fn converse(engine: &ApiEngine, turn: &EngineTurn, speaker: &Speaker) -> Result<EngineOutcome, EngineFailure> {
    if turn.model.trim().is_empty() {
        return Err(EngineFailure::new(FailureKind::Failed, format!("Pick a model for this bot: {} has no default one.", engine.name)));
    }
    let client = engine.client();
    // A model on this computer goes on until Stop, unless a number of tries was set.
    let endless = engine.local && engine.patience.tries.is_none();
    let mut messages = turn.messages.clone();
    let pictured = (!turn.images.is_empty()).then(|| messages.iter().rposition(|m| matches!(m, EngineMessage::User { .. }))).flatten();
    let mut allowed = Allowed {
        tools: !turn.tools.is_empty(),
        usage: true,
        pictures: pictured.is_some(),
        thinking: turn.effort.is_some() || (engine.local && engine.patience.default_think_off),
    };
    let (mut usage, mut cost, mut context) = (EngineUsage::default(), None, ContextFill { limit_tokens: turn.max_context, ..ContextFill::default() });
    // The answer so far, when it was cut and is being carried on.
    let mut carried = String::new();
    let (mut continues, mut nudges, mut broken) = (0, 0, 0);
    loop {
        let sink = Sink { speaker, midway: !carried.is_empty() };
        let request = Request { engine, client: &client, turn, messages: &messages, pictured, allowed };
        let mut round = one_round(request, &sink, &mut allowed, endless || continues < MOST_CONTINUES).await?;
        let used = round.usage.unwrap_or_else(|| guess(turn, &messages, &round));
        usage.add(used);
        cost = match (cost, round.cost) {
            (Some(a), Some(b)) => Some(a + b),
            (a, b) => a.or(b),
        };
        if !used.estimated {
            context.used_tokens = Some(used.prompt_tokens);
        }
        let unfinished = round.calls.is_empty() && matches!(round.finish.as_deref(), Some("length" | "cut")) && !round.text.trim().is_empty();
        if unfinished && carried.len() + round.text.len() >= MOST_ANSWER {
            speaker.notice("This answer got too long, so Catbot stopped it here.");
            round.finish = Some("length".into());
        } else if unfinished && (endless || continues < MOST_CONTINUES) {
            continues += 1;
            // Without a limit on how often, each time waits longer: a server that keeps breaking off
            // must not be asked in a tight loop. An answer that only ran to its limit has a few free.
            let free = if round.finish.as_deref() == Some("cut") { 0 } else { MOST_CONTINUES };
            if endless && continues > free {
                tokio::time::sleep(engine.patience.wait_before((continues - free) as u32)).await;
            }
            if !carried.is_empty() {
                // The last request to carry on, and the part it answered, make way for the whole.
                messages.truncate(messages.len() - 2);
            }
            carried.push_str(&round.text);
            messages.push(EngineMessage::assistant(carried.clone()));
            messages.push(EngineMessage::user(CARRY_ON));
            continue;
        }
        if !carried.is_empty() {
            messages.truncate(messages.len() - 2);
            round.text = std::mem::take(&mut carried) + &round.text;
        }
        let calls: Vec<Call> = std::mem::take(&mut round.calls).into_values().filter(|c| !c.name.is_empty()).collect();
        if calls.is_empty() && allowed.tools && stalled(&round.text) {
            if endless || nudges < MOST_NUDGES {
                nudges += 1;
                speaker.paragraph();
                speaker.notice(format!("It stopped in the middle of its task, so Catbot told it to carry on ({nudges})."));
                if nudges > MOST_NUDGES {
                    tokio::time::sleep(engine.patience.wait_before((nudges - MOST_NUDGES) as u32)).await;
                }
                if !round.text.trim().is_empty() {
                    messages.push(EngineMessage::assistant(round.text));
                }
                // Said once is enough for a model that answers nothing.
                if messages.last() != Some(&EngineMessage::user(NUDGE)) {
                    messages.push(EngineMessage::user(NUDGE));
                }
                continue;
            }
            round.finish = Some("stalled".into());
            speaker.notice(format!("The model stopped in the middle of its task {MOST_NUDGES} times in a row, so Catbot stopped here."));
        }
        if calls.is_empty() && speaker.text().trim().is_empty() {
            return Err(EngineFailure::new(FailureKind::Failed, format!("{} answered with nothing. Try again, or pick another model.", engine.name)));
        }
        let read: Vec<Result<EngineToolCall, String>> = calls.iter().map(parsed).collect();
        if read.iter().any(Result::is_err) {
            broken += 1;
            if broken > MOST_BROKEN_CALLS {
                return Err(EngineFailure::new(FailureKind::Failed, format!("{} keeps calling tools in a way Catbot can't read. Try another model.", turn.model)));
            }
            speaker.paragraph();
            give_back(&mut messages, round.text, &calls, read);
            continue;
        }
        speaker.usage(usage);
        return Ok(EngineOutcome {
            text: speaker.text(),
            tool_calls: read.into_iter().flatten().collect(),
            usage,
            context,
            session: None,
            model: turn.model.clone(),
            stop_reason: round.finish,
            cost_usd: cost,
            pictures_left_out: pictured.is_some() && !allowed.pictures,
        });
    }
}

/// One request that was answered, however many it took.
async fn one_round(mut request: Request<'_>, sink: &Sink<'_>, allowed: &mut Allowed, may_carry_on: bool) -> Result<Round, EngineFailure> {
    let engine = request.engine;
    let mut tries: u32 = 0;
    loop {
        request.allowed = *allowed;
        let failure = match ask(&request, sink).await {
            Ok(round) => return Ok(round),
            Err(failure) => failure,
        };
        match failure {
            Failure::NoUsageOption if allowed.usage => allowed.usage = false,
            Failure::NoThinking if allowed.thinking => allowed.thinking = false,
            Failure::NoPictures if allowed.pictures => {
                allowed.pictures = false;
                sink.speaker.notice(format!("{} can only read text, so the picture was left out.", request.turn.model));
            }
            Failure::NoTools if allowed.tools => {
                allowed.tools = false;
                sink.speaker.notice(format!("{} can't use tools, so it answers without them.", request.turn.model));
            }
            // Some of the answer came: it is kept and carried on. A tool call may be cut too, so
            // those are left out.
            Failure::Cut { partial, .. } if !partial.text.trim().is_empty() && may_carry_on => {
                return Ok(Round { text: partial.text, usage: partial.usage, finish: Some("cut".into()), ..Round::default() });
            }
            Failure::Cut { why, .. } | Failure::Down(why) if engine.local && engine.patience.tries.is_none_or(|most| tries < most) => {
                tries += 1;
                let wait = engine.patience.wait_before(tries);
                let of = engine.patience.tries.map(|most| format!(" of {most}")).unwrap_or_default();
                sink.speaker.notice(format!("{why} Trying again in {} seconds (try {tries}{of}).", wait.as_secs()));
                tokio::time::sleep(wait).await;
            }
            Failure::Cut { partial, .. } if !engine.local && partial.text.trim().is_empty() && tries < MOST_RETRIES => {
                tries += 1;
                tokio::time::sleep(Duration::from_millis(800 * u64::from(tries))).await;
            }
            other => return Err(failed(other)),
        }
    }
}

fn failed(failure: Failure) -> EngineFailure {
    let (kind, words) = match failure {
        Failure::NoTools => (FailureKind::Failed, "This model can't use tools.".to_string()),
        Failure::NoUsageOption => (FailureKind::Failed, "This API doesn't report usage.".to_string()),
        Failure::NoPictures => (FailureKind::Failed, "This model can't look at pictures.".to_string()),
        Failure::NoThinking => (FailureKind::Failed, "This model has no thinking levels.".to_string()),
        Failure::Cut { why, .. } => (FailureKind::Broken, format!("{why} Try again.")),
        Failure::Down(why) => (FailureKind::Unavailable, why),
        Failure::Key(why) => (FailureKind::NotSignedIn, why),
        Failure::Limit(why) => (FailureKind::Limit, why),
        Failure::Other(why) => (FailureKind::Failed, why),
        Failure::TooLong { holds, why } => {
            return EngineFailure { holds_tokens: holds.map(|h| h.min(u64::from(u32::MAX)) as u32), ..EngineFailure::new(FailureKind::TooLong, why) };
        }
    };
    EngineFailure::new(kind, words)
}

fn parsed(call: &Call) -> Result<EngineToolCall, String> {
    let arguments = match call.arguments.trim() {
        "" | "null" => json!({}),
        text => serde_json::from_str::<Value>(text).map_err(|e| e.to_string())?,
    };
    // Some models send the object as a string.
    let arguments = match &arguments {
        Value::String(inner) => serde_json::from_str(inner).map_err(|e| e.to_string())?,
        _ => arguments,
    };
    if !arguments.is_object() {
        return Err("the arguments must be a JSON object".into());
    }
    Ok(EngineToolCall { id: call.id.clone(), name: call.name.clone(), arguments })
}

/// Tells the model which of its calls couldn't be read. None of that step runs.
fn give_back(messages: &mut Vec<EngineMessage>, text: String, calls: &[Call], read: Vec<Result<EngineToolCall, String>>) {
    let mut tool_calls = Vec::new();
    let mut results = Vec::new();
    for (call, read) in calls.iter().zip(read) {
        let (arguments, said) = match read {
            Ok(good) => (good.arguments, "Not run, because another call in this step couldn't be read. Call it again.".to_string()),
            Err(why) => (json!({}), format!("Error: the arguments weren't valid JSON ({why}). Call it again.")),
        };
        tool_calls.push(EngineToolCall { id: call.id.clone(), name: call.name.clone(), arguments });
        results.push(EngineMessage::ToolResult { call_id: call.id.clone(), name: call.name.clone(), ok: false, text: said });
    }
    messages.push(EngineMessage::Assistant { text, tool_calls });
    messages.extend(results);
}

fn guess(turn: &EngineTurn, messages: &[EngineMessage], round: &Round) -> EngineUsage {
    let sent = turn.instructions.len() + serde_json::to_string(messages).map(|s| s.len()).unwrap_or(0) + serde_json::to_string(&turn.tools).map(|s| s.len()).unwrap_or(0);
    EngineUsage::guess(sent, round.text.len() + round.calls.values().map(|c| c.name.len() + c.arguments.len()).sum::<usize>())
}

/// Whether an answer with no tool call stops in the middle of a task: it is empty, or its last
/// sentence only says what it will do next.
pub fn stalled(text: &str) -> bool {
    let text = text.trim();
    if text.is_empty() {
        return true;
    }
    if text.ends_with('?') {
        return false;
    }
    let body = text.trim_end_matches(['.', ':', '…', ' ', '\n']);
    let last = body.rsplit(['\n', '.', '!']).map(str::trim).find(|s| !s.is_empty()).unwrap_or(body);
    let last = last.trim_start_matches(['-', '*', '#', ' ']).to_lowercase();
    let last = ["now, ", "now ", "next, ", "next ", "first, ", "first ", "ok, ", "okay, ", "so "].iter().fold(last, |l, lead| l.strip_prefix(lead).map(str::to_string).unwrap_or(l));
    if ["let me know", "if you", "you can", "when you"].iter().any(|w| last.contains(w)) {
        return false;
    }
    ["let me ", "let's ", "i'll ", "i will ", "i'm going to ", "i am going to ", "going to "].iter().any(|w| last.starts_with(w))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_model_that_stops_mid_task_is_told_apart_from_one_that_finished() {
        for stopped in ["", "Data lives in my own workspace. Let me confirm its exact shape.", "Everything's verified. Now I'll build the repo for real:", "I'm going to check the tests…"] {
            assert!(stalled(stopped), "{stopped:?}");
        }
        for finished in ["Done: the tests pass.", "Let me know what you think.", "Should I build it now?", "I'll leave the styling to you if you want to change it."] {
            assert!(!stalled(finished), "{finished:?}");
        }
    }

    #[test]
    fn waits_grow_to_a_minute() {
        assert_eq!((1..=7).map(|n| crate::Patience::default().wait_before(n).as_secs()).collect::<Vec<_>>(), [2, 4, 8, 16, 32, 60, 60]);
    }
}
