//! The models an AI offers, for the picker: asked of its program or its API, or Catbot's own list.

use std::time::{Duration, Instant};

use engine_acp::{ask_models, known_levels, known_models};
use serde::Serialize;

use crate::catalogue::{StaticEngine, find};
use crate::drivers::api_kind;
use crate::{EngineError, EngineHub, EngineProtocol, Patience, efforts};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ListedModel {
    pub id: String,
    pub label: String,
    /// How hard it can be told to think, from least to most.
    pub efforts: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ModelList {
    pub models: Vec<ListedModel>,
    /// `program`, `api` or `built-in`.
    pub from: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// How long a list that was asked for is good.
const KEEP: Duration = Duration::from_secs(300);

fn from_word(e: &StaticEngine) -> &'static str {
    if api_kind(e.protocol).is_some() { "api" } else { "program" }
}

impl EngineHub {
    /// `ask`: ask the program or the API when no list is known. `again`: ask even when one is.
    pub async fn list_models(&self, engine_id: &str, ask: bool, again: bool) -> Result<ModelList, EngineError> {
        let e = find(engine_id)?;
        let known = self.kept(e, if again { Duration::ZERO } else { KEEP });
        if known.is_none() && (ask || again) && e.protocol != EngineProtocol::ClaudeCli {
            match self.ask(e).await {
                Ok(models) => {
                    self.listed.lock().unwrap_or_else(|e| e.into_inner()).insert(e.id.into(), (Instant::now(), models.clone()));
                    return Ok(ModelList { models: with_default(e, models), from: from_word(e), error: None });
                }
                // The list it gave before, and why there is no newer one.
                Err(why) => return Ok(ModelList { models: self.known_models(e), from: self.kept(e, Duration::MAX).map_or("built-in", |_| from_word(e)), error: Some(why) }),
            }
        }
        let from = if known.is_some() { from_word(e) } else { "built-in" };
        Ok(ModelList { models: known.map(|m| with_default(e, m)).unwrap_or_else(|| built_in(e)), from, error: None })
    }

    /// The best list there is without asking anyone.
    pub(crate) fn known_models(&self, e: &StaticEngine) -> Vec<ListedModel> {
        self.kept(e, Duration::MAX).map(|m| with_default(e, m)).unwrap_or_else(|| built_in(e))
    }

    fn kept(&self, e: &StaticEngine, within: Duration) -> Option<Vec<ListedModel>> {
        if within == Duration::ZERO {
            return None;
        }
        let listed = self.listed.lock().unwrap_or_else(|e| e.into_inner()).get(e.id).filter(|(at, _)| at.elapsed() < within).map(|(_, m)| m.clone());
        listed.or_else(|| {
            // An agent's own list is kept from its last run, until a new version or sign-in.
            let known = (e.protocol == EngineProtocol::AcpAgent).then(|| known_models(&self.parts.homes, e.id)).flatten()?;
            Some(self.with_levels(e, known.options))
        })
    }

    fn with_levels(&self, e: &StaticEngine, models: Vec<(String, String)>) -> Vec<ListedModel> {
        let levels: Vec<String> = known_levels(&self.parts.homes, e.id).map(|l| l.options.into_iter().map(|(id, _)| id).collect()).unwrap_or_default();
        models.into_iter().map(|(id, label)| ListedModel { id, label, efforts: levels.clone() }).collect()
    }

    async fn ask(&self, e: &StaticEngine) -> Result<Vec<ListedModel>, String> {
        if let Some(kind) = api_kind(e.protocol) {
            let engine = self.api_engine(e, kind, Patience::default()).map_err(|f| f.message)?;
            let models = engine_api::models(&engine).await?;
            return Ok(models.into_iter().map(|(id, label)| ListedModel { efforts: efforts::known(e, &id), id, label }).collect());
        }
        let homes = &self.parts.homes;
        if e.id == engine_codex::CHATGPT {
            return Ok(codex(self.parts.plan.models().await?));
        }
        let program = self.program_of(e).ok_or_else(|| format!("{} isn't installed.", e.name))?;
        match e.protocol {
            EngineProtocol::CodexCli => Ok(codex(engine_codex::models(&program, homes).await?)),
            EngineProtocol::PiRpc => {
                let levels = |thinks| if thinks { ["off", "minimal", "low", "medium", "high", "xhigh"].map(String::from).to_vec() } else { Vec::new() };
                Ok(engine_pi::models(&program, homes).await?.into_iter().map(|m| ListedModel { id: m.id, label: m.label, efforts: levels(m.thinks) }).collect())
            }
            _ => {
                let agent = self.agent(e).ok_or_else(|| format!("{} isn't installed.", e.name))?;
                let listed = ask_models(&agent).await?;
                Ok(self.with_levels(e, listed.options))
            }
        }
    }
}

fn codex(models: Vec<engine_codex::CodexModel>) -> Vec<ListedModel> {
    models.into_iter().map(|m| ListedModel { id: m.id, label: m.label, efforts: m.efforts }).collect()
}

fn built_in(e: &StaticEngine) -> Vec<ListedModel> {
    e.models.iter().map(|(id, label)| ListedModel { id: (*id).into(), label: (*label).into(), efforts: efforts::known(e, id) }).collect()
}

/// "Default" stays the first choice of an AI that has a model of its own to use.
fn with_default(e: &StaticEngine, models: Vec<ListedModel>) -> Vec<ListedModel> {
    let mut models = filter_models(e, models);
    if e.default_model.is_empty() && !models.iter().any(|m| m.id.is_empty()) {
        let efforts = models.first().map(|m| m.efforts.clone()).unwrap_or_default();
        models.insert(0, ListedModel { id: String::new(), label: "Default".into(), efforts });
    }
    models
}

/// Drops redundant orchestrator and Claude entries from Antigravity's picker (Catbot itself handles
/// orchestration and has dedicated Claude engines).
fn filter_models(e: &StaticEngine, models: Vec<ListedModel>) -> Vec<ListedModel> {
    if e.id != "antigravity" {
        return models;
    }
    models
        .into_iter()
        .filter(|m| {
            let id = m.id.to_ascii_lowercase();
            let label = m.label.to_ascii_lowercase();
            !id.contains("orchestrator") && !label.contains("orchestrator") && !id.starts_with("claude")
        })
        .collect()
}
