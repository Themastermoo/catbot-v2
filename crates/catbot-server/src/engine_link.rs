//! Joins chat's turns to `engine-hub` (`engine.turn/v1`).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use chat_hub::FallbackEntry;
use chat_hub::links::{ChatEngine, EngineAnswer, EngineTraits};
use engine_hub::{EngineHub, EngineProtocol};
use engine_port::{EngineFailure, EngineTurn, FailureKind, TurnLinks};

pub struct EngineLink {
    hub: Arc<EngineHub>,
    known: Mutex<HashMap<String, EngineTraits>>,
}

impl EngineLink {
    pub fn new(hub: Arc<EngineHub>) -> Self {
        Self { hub, known: Mutex::default() }
    }
}

#[async_trait]
impl ChatEngine for EngineLink {
    fn traits(&self, engine_id: &str) -> EngineTraits {
        let mut known = self.known.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(traits) = known.get(engine_id) {
            return traits.clone();
        }
        // An AI nobody knows: the hub refuses it in words when it is asked.
        let Ok(engine) = self.hub.describe_engine(engine_id, &[]) else {
            return EngineTraits { name: engine_id.into(), ..EngineTraits::default() };
        };
        let local = matches!(engine.protocol, EngineProtocol::OllamaNative | EngineProtocol::LmStudioApi);
        let api = local || matches!(engine.protocol, EngineProtocol::AnthropicApi | EngineProtocol::OpenAiCompatApi);
        let claude = matches!(engine.protocol, EngineProtocol::ClaudeCli | EngineProtocol::AnthropicApi);
        let traits = EngineTraits {
            name: engine.name,
            local,
            runs_tools_itself: !api,
            // The port has no way yet to tell an account program "no tools, no files".
            answers_bare: api,
            compacts_itself: matches!(engine.protocol, EngineProtocol::ClaudeCli),
            window: claude.then_some(200_000),
        };
        known.insert(engine_id.into(), traits.clone());
        traits
    }

    async fn run(&self, engine_id: &str, turn: EngineTurn, fallbacks: &[FallbackEntry], links: TurnLinks) -> Result<EngineAnswer, EngineFailure> {
        let fallbacks: Vec<engine_hub::FallbackEntry> =
            fallbacks.iter().map(|f| engine_hub::FallbackEntry { engine: f.engine.clone(), model: f.model.clone() }).collect();
        let done = self.hub.run_turn_streaming(engine_id, turn, &fallbacks, links).await.map_err(sorted)?;
        Ok(EngineAnswer { engine_id: done.engine_id, engine_name: done.engine_name, outcome: done.outcome })
    }
}

/// The older drivers call every answer that is not 200 "unavailable". A request that was refused
/// (no such model) is refused again however often it is sent, so it is not tried again.
fn sorted(mut failure: EngineFailure) -> EngineFailure {
    let refused = failure.message.split("HTTP 4").nth(1).is_some_and(|rest| !rest.starts_with("08") && !rest.starts_with("29"));
    if failure.kind == FailureKind::Unavailable && refused {
        failure.kind = FailureKind::Failed;
    }
    failure
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refusal_is_not_an_outage() {
        let kind = |words: &str| sorted(EngineFailure::new(FailureKind::Unavailable, words)).kind;
        assert_eq!(kind("Ollama HTTP 404: model 'x' not found"), FailureKind::Failed);
        assert_eq!(kind("Ollama HTTP 429: slow down"), FailureKind::Unavailable);
        assert_eq!(kind("Ollama HTTP 500: crashed"), FailureKind::Unavailable);
        assert_eq!(kind("Ollama unreachable"), FailureKind::Unavailable);
    }
}
