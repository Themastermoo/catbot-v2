//! Joins chat's turns to `engine-hub` (`engine.turn/v1`).

use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use chat_hub::FallbackEntry;
use chat_hub::links::{ChatEngine, EngineAnswer, EngineTraits};
use engine_api::{ApiDriver, ApiEngine, ApiKind};
use engine_hub::{EngineHub, EngineProtocol};
use engine_port::{EngineDriver, EngineFailure, EngineTurn, FailureKind, TurnLinks};
use expansion_hub::SqliteExpansionHub;

use crate::local_prefs::LocalModelPrefs;

fn loopback_addr(endpoint: &str) -> Option<SocketAddr> {
    let rest = endpoint.trim().strip_prefix("http://")?;
    let host_port = rest.split('/').next()?;
    let addr: SocketAddr = if host_port.starts_with("localhost:") {
        host_port.replacen("localhost:", "127.0.0.1:", 1).parse().ok()?
    } else {
        host_port.parse().ok()?
    };
    addr.ip().is_loopback().then_some(addr)
}

async fn endpoint_ready(addr: SocketAddr) -> bool {
    tokio::time::timeout(Duration::from_millis(150), tokio::net::TcpStream::connect(addr))
        .await
        .is_ok_and(|res| res.is_ok())
}

fn find_pitcrew_binary() -> Option<PathBuf> {
    if let Ok(path) = std::env::var("CATBOT_PITCREW_BIN")
        .or_else(|_| std::env::var("QWEN_CHAUFFER_BIN"))
    {
        let p = PathBuf::from(path);
        if p.is_file() {
            return Some(p);
        }
    }
    let home = std::env::var_os("HOME").map(PathBuf::from)?;
    let p = home.join("Projects/CatbotPitCrew/target/release/catbot-pitcrew");
    p.is_file().then_some(p)
}

async fn ensure_pitcrew_ready(endpoint: &str) -> bool {
    let Some(addr) = loopback_addr(endpoint) else {
        return false;
    };
    if endpoint_ready(addr).await {
        return true;
    }
    let Some(bin) = find_pitcrew_binary() else {
        return false;
    };
    let _ = Command::new(&bin)
        .env("CATBOT_PITCREW_LISTEN", addr.to_string())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    for _ in 0..8 {
        tokio::time::sleep(Duration::from_millis(100)).await;
        if endpoint_ready(addr).await {
            return true;
        }
    }
    false
}

pub struct EngineLink {
    hub: Arc<EngineHub>,
    home_dir: PathBuf,
    expansion_hub: Arc<SqliteExpansionHub>,
    known: Mutex<HashMap<String, EngineTraits>>,
}

impl EngineLink {
    pub fn new(hub: Arc<EngineHub>, home_dir: PathBuf, expansion_hub: Arc<SqliteExpansionHub>) -> Self {
        Self { hub, home_dir, expansion_hub, known: Mutex::default() }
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
            let managed = self.expansion_hub.get("pitcrew");
            let pitcrew_allowed = managed.as_ref().is_none_or(|m| m.enabled);
            let endpoint = managed
                .map(|m| m.endpoint)
                .unwrap_or_else(|| prefs.pitcrew_endpoint.clone());
            if prefs.is_pitcrew(&turn.bot_id) && pitcrew_allowed && ensure_pitcrew_ready(&endpoint).await {
                let mut patience = prefs.to_patience();
                // Fail fast on unreachable/dropped proxy so we fall back directly to Ollama instead
                // of looping "Couldn't reach Catbot PitCrew... Trying again in 2 seconds".
                patience.tries = Some(0);
                let driver = ApiDriver::new(ApiEngine {
                    id: "ollama".into(),
                    name: "Catbot PitCrew".into(),
                    kind: ApiKind::Ollama,
                    url: endpoint,
                    key: None,
                    local: true,
                    patience,
                });
                match driver.run_turn(turn.clone(), links.clone()).await {
                    Ok(outcome) => {
                        return Ok(EngineAnswer {
                            engine_id: "ollama".into(),
                            engine_name: "Catbot PitCrew".into(),
                            outcome,
                        });
                    }
                    Err(err) if err.kind == FailureKind::Unavailable => {
                        // Fall through cleanly to direct Ollama below.
                    }
                    Err(err) => return Err(err),
                }
            }
        }
        let fallbacks: Vec<engine_hub::FallbackEntry> =
            fallbacks.iter().map(|f| engine_hub::FallbackEntry { engine: f.engine.clone(), model: f.model.clone() }).collect();
        let done = self.hub.run_turn_streaming(engine_id, turn, &fallbacks, links).await?;
        Ok(EngineAnswer { engine_id: done.engine_id, engine_name: done.engine_name, outcome: done.outcome })
    }
}
