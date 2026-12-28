//! Joins chat's turns to `engine-hub` (`engine.turn/v1`).

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use chat_hub::FallbackEntry;
use chat_hub::links::{ChatEngine, EngineAnswer, EngineTraits};
use engine_api::{ApiDriver, ApiEngine, ApiKind};
use engine_hub::{EngineHub, EngineProtocol};
use engine_port::{EngineDriver, EngineFailure, EngineTurn, TurnLinks};

use crate::local_prefs::LocalModelPrefs;

pub struct EngineLink {
    hub: Arc<EngineHub>,
    home_dir: PathBuf,
    known: Mutex<HashMap<String, EngineTraits>>,
}

impl EngineLink {
    pub fn new(hub: Arc<EngineHub>, home_dir: PathBuf) -> Self {
        Self { hub, home_dir, known: Mutex::default() }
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
        let program = matches!(engine.protocol, EngineProtocol::ClaudeCli);
        let claude = program || matches!(engine.protocol, EngineProtocol::AnthropicApi);
        let traits = EngineTraits {
            name: engine.name,
            local,
            runs_tools_itself: !api,
            answers_bare: self.hub.answers_bare(engine_id),
            compacts_itself: program,
            window: claude.then_some(200_000),
            small_model: program.then(|| "haiku".into()),
        };
        known.insert(engine_id.into(), traits.clone());
        traits
    }

    async fn run(&self, engine_id: &str, turn: EngineTurn, fallbacks: &[FallbackEntry], links: TurnLinks) -> Result<EngineAnswer, EngineFailure> {
        if engine_id == "ollama" {
            let prefs = LocalModelPrefs::load(&self.home_dir);
            if prefs.is_chauffeur(&turn.bot_id) {
                let driver = ApiDriver::new(ApiEngine {
                    id: "ollama".into(),
                    name: "QwenChauffer".into(),
                    kind: ApiKind::Ollama,
                    url: prefs.chauffeur_endpoint.clone(),
                    key: None,
                    local: true,
                    patience: prefs.to_patience(),
                });
                if let Ok(outcome) = driver.run_turn(turn.clone(), links.clone()).await {
                    return Ok(EngineAnswer {
                        engine_id: "ollama".into(),
                        engine_name: "QwenChauffer".into(),
                        outcome,
                    });
                }
            }
        }
        let fallbacks: Vec<engine_hub::FallbackEntry> =
            fallbacks.iter().map(|f| engine_hub::FallbackEntry { engine: f.engine.clone(), model: f.model.clone() }).collect();
        let done = self.hub.run_turn_streaming(engine_id, turn, &fallbacks, links).await?;
        Ok(EngineAnswer { engine_id: done.engine_id, engine_name: done.engine_name, outcome: done.outcome })
    }
}
