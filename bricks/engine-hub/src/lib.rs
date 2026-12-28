//! The AIs a bot can run on (`engine.hub/v1`): the catalogue, the keys, which one is ready, which
//! one answers, and its limits. The drivers run the turns. See README.md.

mod catalogue;
mod choose;
mod describe;
mod drivers;
mod efforts;
mod installs;
mod keys;
mod limits;
mod models;
mod sign_ins;

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant};

use engine_bridge::Helper;
use engine_codex::Plan;
use engine_port::UsageSink;
use engine_setup::{OpenRouterLogIn, Registry, Source};
use serde::{Deserialize, Serialize};
use thiserror::Error;

pub use catalogue::{EngineGroup, EngineProtocol, ModelChoice};
pub use choose::HubOutcome;
pub use describe::EngineDescriptor;
pub use engine_api::Patience;
pub use engine_kit::Homes;
pub use installs::{InstallState, Latest};
pub use keys::SecretKeyStore;
pub use limits::{Held, LimitLine};
pub use models::{ListedModel, ModelList};
pub use sign_ins::LoginSessionInfo;

pub const CONTRACT: &str = "engine.hub/v1";

/// An AI to go to, in order, when a bot's own can't answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FallbackEntry {
    pub engine: String,
    #[serde(default)]
    pub model: Option<String>,
}

#[derive(Debug, Error)]
pub enum EngineError {
    #[error("Catbot doesn't know the AI '{0}'.")]
    UnknownEngine(String),
    #[error("{engine_name} isn't signed in. {hint}")]
    NotSignedIn { engine_id: String, engine_name: String, hint: String },
    #[error("{engine_name} isn't installed. {hint}")]
    NotInstalled { engine_id: String, engine_name: String, program: String, hint: String },
    #[error("{detail}")]
    RateLimited { engine_id: String, detail: String },
    #[error("{detail}")]
    Unavailable { engine_id: String, detail: String },
    #[error("stopped")]
    Cancelled,
    #[error("Catbot couldn't save that: {0}")]
    Io(#[from] std::io::Error),
}

type OpenPage = Arc<dyn Fn(&str) + Send + Sync>;

/// What the hub stands on. [`HubParts::here`] is this computer; tests give their own.
pub struct HubParts {
    pub homes: Homes,
    /// The program that carries questions for account programs. None: the one this process can be.
    pub helper: Option<Helper>,
    pub plan: Arc<Plan>,
    pub registry: Registry,
    pub openrouter: OpenRouterLogIn,
    /// Opens a sign-in page in the person's browser.
    pub open_page: OpenPage,
    /// In place of a maker's install line, by AI.
    pub install_lines: HashMap<String, String>,
    /// In place of a pinned download, by AI.
    pub downloads: HashMap<String, Source>,
    /// How long to wait before an AI that didn't answer is tried once more.
    pub retry_wait: Duration,
}

impl HubParts {
    pub fn here(home_dir: PathBuf) -> Self {
        Self { open_page: Arc::new(engine_setup::open_in_browser), ..Self::at(Homes::here(home_dir)) }
    }

    /// With these homes. It opens no browser.
    pub fn at(homes: Homes) -> Self {
        Self {
            plan: Arc::new(Plan::new(homes.catbot.join("chatgpt").join("account"))),
            homes,
            helper: None,
            registry: Registry::default(),
            openrouter: OpenRouterLogIn::default(),
            open_page: Arc::new(|_| {}),
            install_lines: HashMap::new(),
            downloads: HashMap::new(),
            retry_wait: Duration::from_secs(5),
        }
    }
}

pub struct EngineHub {
    parts: HubParts,
    secrets: Arc<SecretKeyStore>,
    url_overrides: Mutex<BTreeMap<String, String>>,
    patience: RwLock<Patience>,
    limits: limits::LimitBook,
    usage: OnceLock<Arc<dyn UsageSink>>,
    sign_ins: sign_ins::SignIns,
    installs: installs::Installs,
    /// The models a program or an API listed, and when.
    listed: Mutex<HashMap<String, (Instant, Vec<ListedModel>)>>,
    windows: tokio::sync::Mutex<Option<(Instant, Vec<engine_codex::PlanWindow>)>>,
}

impl EngineHub {
    pub fn new(home_dir: PathBuf) -> Self {
        Self::with(HubParts::here(home_dir))
    }

    pub fn with(parts: HubParts) -> Self {
        Self {
            secrets: Arc::new(SecretKeyStore::open(&parts.homes.catbot)),
            parts,
            url_overrides: Mutex::default(),
            patience: RwLock::default(),
            limits: limits::LimitBook::default(),
            usage: OnceLock::new(),
            sign_ins: sign_ins::SignIns::default(),
            installs: installs::Installs::default(),
            listed: Mutex::default(),
            windows: tokio::sync::Mutex::default(),
        }
    }

    /// Told what each turn used. Set once, when the host starts.
    pub fn set_usage_sink(&self, sink: Arc<dyn UsageSink>) {
        let _ = self.usage.set(sink);
    }

    /// How patient Catbot is with models on this computer.
    pub fn set_local_patience(&self, patience: Patience) {
        *self.patience.write().unwrap_or_else(|e| e.into_inner()) = patience;
    }

    pub fn set_url_override(&self, engine_id: &str, base_url: String) {
        self.url_overrides.lock().unwrap_or_else(|e| e.into_inner()).insert(engine_id.to_string(), base_url);
    }

    pub fn set_api_key(&self, engine_id: &str, key: &str) -> Result<String, EngineError> {
        let engine = catalogue::find(engine_id)?;
        if engine.group != EngineGroup::Api {
            return Err(EngineError::Unavailable { engine_id: engine.id.into(), detail: format!("{} doesn't take a key here.", engine.name) });
        }
        let shown = self.secrets.set_key(engine.id, key)?;
        self.fresh(engine.id);
        Ok(shown)
    }

    /// Reads a stored API key for internal host features (e.g. online TTS). Never exposed to bots or HTTP.
    pub fn api_key(&self, engine_id: &str) -> Option<String> {
        catalogue::find(engine_id).ok().and_then(|e| self.key_of(e))
    }

    pub fn clear_api_key(&self, engine_id: &str) -> Result<(), EngineError> {
        let engine = catalogue::find(engine_id)?;
        self.secrets.clear_key(engine.id)?;
        self.fresh(engine.id);
        Ok(())
    }

    /// A new key, sign-in or version: what was known of the old one no longer counts.
    fn fresh(&self, engine_id: &str) {
        self.limits.lift(engine_id);
        self.listed.lock().unwrap_or_else(|e| e.into_inner()).remove(engine_id);
        engine_acp::forget_lists(&self.parts.homes, engine_id);
    }
}
