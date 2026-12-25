//! Which AI answers: the bot's own first, at every message; then its list, in order, when that one
//! couldn't answer and has said nothing. Only the list is ever used, so a bot on this computer
//! stays on it unless the person put an online AI there.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use engine_api::Patience;
use engine_kit::until_cancelled;
use engine_port::{EngineFailure, EngineOutcome, EngineTurn, FailureKind, TurnLinks};
use turn_port::{TurnEvent, TurnObserver};

use crate::catalogue::{StaticEngine, find};
use crate::{EngineGroup, EngineHub, EngineProtocol, FallbackEntry, efforts, limits};

/// A finished turn, and who answered.
#[derive(Debug, Clone, PartialEq)]
pub struct HubOutcome {
    pub engine_id: String,
    pub engine_name: String,
    /// A fallback answered.
    pub switched: bool,
    /// Why the bot's own AI didn't.
    pub why_switched: Option<String>,
    pub outcome: EngineOutcome,
}

/// Passes events on, and remembers whether anything was said or done.
struct Heard {
    inner: Arc<dyn TurnObserver>,
    said: AtomicBool,
    acted: AtomicBool,
}
impl TurnObserver for Heard {
    fn on_event(&self, event: TurnEvent) {
        match &event {
            TurnEvent::Text { delta } if !delta.trim().is_empty() => self.said.store(true, Ordering::Relaxed),
            TurnEvent::ToolStarted { .. } => self.acted.store(true, Ordering::Relaxed),
            _ => {}
        }
        self.inner.on_event(event);
    }
}

impl EngineHub {
    pub fn answers_bare(&self, engine_id: &str) -> bool {
        find(engine_id).is_ok_and(answers_bare)
    }

    /// Runs a turn on `engine_id`, or on the first of `fallbacks` that can.
    pub async fn run_turn_streaming(&self, engine_id: &str, turn: EngineTurn, fallbacks: &[FallbackEntry], links: TurnLinks) -> Result<HubOutcome, EngineFailure> {
        let patience = *self.patience.read().unwrap_or_else(|e| e.into_inner());
        let own = find(engine_id).map_err(|e| EngineFailure::new(FailureKind::Failed, e.to_string()))?;
        if turn.bare && !answers_bare(own) {
            return Err(EngineFailure::new(FailureKind::Failed, format!("{} can't be asked without its tools.", own.name)));
        }
        let heard = Arc::new(Heard { inner: links.observer.clone(), said: AtomicBool::new(false), acted: AtomicBool::new(false) });
        let links = TurnLinks { observer: heard.clone(), ..links };
        let mut first = match self.attempt(own, turn.clone(), &links, &heard, patience).await {
            Ok(outcome) => return Ok(finished(own, outcome, None)),
            Err(failure) => failure,
        };
        // A chat that is too long is the caller's to shorten. One that was stopped, or that said
        // something already, isn't said again by another AI.
        let ends = |f: &EngineFailure| matches!(f.kind, FailureKind::Cancelled | FailureKind::TooLong) || heard.said.load(Ordering::Relaxed);
        if ends(&first) {
            return Err(first);
        }
        let mut why = why_not(own, &first);
        let own_why = why.clone();
        let mut couldnt = Vec::new();
        for (at, next) in fallbacks.iter().enumerate() {
            let model = next.model.as_deref().unwrap_or_default().trim();
            // An AI taken out of the catalogue may still be on an old list.
            let Ok(engine) = find(&next.engine) else { continue };
            if turn.bare && !answers_bare(engine) {
                continue;
            }
            if (engine.id == own.id && model == turn.model) || fallbacks[..at].contains(next) {
                continue;
            }
            let label = if model.is_empty() { engine.name.to_string() } else { format!("{} · {model}", engine.name) };
            if !self.is_ready(engine) {
                couldnt.push(format!("{label} isn't set up"));
                continue;
            }
            if let Some(held) = self.limits.held(engine.id) {
                couldnt.push(format!("{label} is at its limit until {}", limits::clock(held.until)));
                continue;
            }
            links.observer.on_event(TurnEvent::Notice { text: format!("{why}, so {label} (next in line) is answering.") });
            let mut stand_in = turn.clone();
            stand_in.model = model.into();
            // Another AI's conversation, and its own words for how hard to think.
            stand_in.session = None;
            stand_in.effort = stand_in.effort.filter(|level| efforts::takes(engine, model, level));
            match self.attempt(engine, stand_in, &links, &heard, patience).await {
                Ok(outcome) => return Ok(finished(engine, outcome, Some(own_why))),
                Err(failure) if ends(&failure) => return Err(failure),
                Err(failure) => {
                    why = format!("{label} couldn't answer either");
                    couldnt.push(format!("{label}: {}", failure.message));
                }
            }
        }
        if !couldnt.is_empty() {
            first.message.push_str(&format!(" Its fallback AIs couldn't answer either ({}).", couldnt.join("; ")));
        }
        Err(first)
    }

    /// One AI, given every fair chance: again when it was out of reach, and in a new conversation
    /// when the old one was the trouble.
    async fn attempt(&self, engine: &StaticEngine, mut turn: EngineTurn, links: &TurnLinks, heard: &Heard, patience: Patience) -> Result<EngineOutcome, EngineFailure> {
        if turn.model.trim().is_empty() {
            turn.model = engine.default_model.into();
        }
        turn.session = turn.session.filter(|s| s.engine_id == engine.id);
        let mut again = engine.group != EngineGroup::Local;
        loop {
            let ran = match self.driver(engine, patience) {
                Ok(driver) => driver.run_turn(turn.clone(), links.clone()).await,
                Err(failure) => Err(failure),
            };
            let mut failure = match ran {
                Ok(outcome) => {
                    self.limits.lift(engine.id);
                    if let Some(sink) = self.usage.get() {
                        sink.used(&turn.bot_id, engine.id, &outcome.model, outcome.usage);
                    }
                    return Ok(outcome);
                }
                Err(failure) => failure,
            };
            if !matches!(failure.kind, FailureKind::Cancelled | FailureKind::TooLong) && (failure.kind == FailureKind::Limit || limits::says_limit(&failure.message)) {
                let held = limits::held_by(&failure.message);
                failure.kind = FailureKind::Limit;
                failure.lifts_at = held.stated.then_some(held.until);
                self.limits.hold(engine.id, held);
            }
            let quiet = !heard.said.load(Ordering::Relaxed) && !heard.acted.load(Ordering::Relaxed);
            match failure.kind {
                FailureKind::Unavailable if quiet && again => {
                    again = false;
                    links.observer.on_event(TurnEvent::Notice { text: format!("{} didn't answer, so Catbot is trying again in a few seconds.", engine.name) });
                    if until_cancelled(&links.cancel, tokio::time::sleep(self.parts.retry_wait)).await.is_none() {
                        return Err(EngineFailure::cancelled());
                    }
                }
                FailureKind::Failed if quiet && turn.session.is_some() => turn.session = None,
                _ => return Err(failure),
            }
        }
    }
}

/// Whether this AI can be asked with no tools and no files in reach ([`EngineTurn::bare`]).
fn answers_bare(engine: &StaticEngine) -> bool {
    matches!(
        engine.protocol,
        EngineProtocol::ClaudeCli | EngineProtocol::AnthropicApi | EngineProtocol::OpenAiCompatApi | EngineProtocol::LmStudioApi | EngineProtocol::OllamaNative
    )
}

fn finished(engine: &StaticEngine, outcome: EngineOutcome, why_switched: Option<String>) -> HubOutcome {
    HubOutcome { engine_id: engine.id.into(), engine_name: engine.name.into(), switched: why_switched.is_some(), why_switched, outcome }
}

/// Why an AI couldn't answer, as the start of a sentence.
fn why_not(engine: &StaticEngine, failure: &EngineFailure) -> String {
    let name = engine.name;
    match failure.kind {
        FailureKind::Limit => match failure.lifts_at {
            Some(until) => format!("{name} is at its usage limit until {}", limits::clock(until)),
            None => format!("{name} is at its usage limit"),
        },
        FailureKind::NotInstalled => format!("{name} isn't installed"),
        FailureKind::NotSignedIn => format!("{name} isn't signed in"),
        FailureKind::Unavailable => format!("{name} didn't answer"),
        _ => {
            let short: String = failure.message.chars().take(120).collect();
            format!("{name} couldn't answer ({})", short.trim_end_matches('.'))
        }
    }
}
