//! `engine.turn/v1` on chat APIs.
//!
//! Catbot keeps the conversation and sends all of it. One run is one answer: its words as they
//! come, and the tools the model wants called. The caller runs those and calls again.

mod converse;
mod models;
mod protocol;
mod round;

use std::time::Duration;

use async_trait::async_trait;
use engine_kit::{Speaker, until_cancelled};
use engine_port::{EngineDriver, EngineFailure, EngineOutcome, EngineTurn, TurnLinks};

pub use converse::stalled;
pub use models::models;

/// How an API is spoken to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApiKind {
    /// `/chat/completions`, as OpenAI and most others, LM Studio too.
    OpenAi,
    /// Anthropic's `/messages`.
    Anthropic,
    /// Ollama's own `/api/chat`, which takes the size of the context.
    Ollama,
}

/// How patient Catbot is with a model on this computer. A big one can be silent for minutes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Patience {
    /// How long it may send nothing. None: no limit.
    pub quiet: Option<Duration>,
    /// How often in a row a failed step is tried again. None: until the person presses Stop.
    pub tries: Option<u32>,
    /// The first wait before another try. It doubles each time, to a minute at most.
    pub first_wait: Duration,
    /// Ollama `keep_alive` in minutes (`Some(u32::MAX)` means `-1` / never unload).
    pub keep_alive_minutes: Option<u32>,
    /// Send `think: false` on local Ollama models when the bot has no explicit Thinking effort.
    pub default_think_off: bool,
}

impl Default for Patience {
    fn default() -> Self {
        Self {
            quiet: None,
            tries: None,
            first_wait: Duration::from_secs(2),
            keep_alive_minutes: Some(30),
            default_think_off: true,
        }
    }
}

impl Patience {
    fn wait_before(&self, attempt: u32) -> Duration {
        self.first_wait.saturating_mul(1 << attempt.saturating_sub(1).min(5)).min(Duration::from_secs(60))
    }
}

#[derive(Clone)]
pub struct ApiEngine {
    pub id: String,
    pub name: String,
    pub kind: ApiKind,
    /// The address, with `/v1` where the API has it.
    pub url: String,
    pub key: Option<String>,
    /// On this computer: free, slow, and with no other way to go.
    pub local: bool,
    pub patience: Patience,
}

impl std::fmt::Debug for ApiEngine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "ApiEngine({}, {})", self.id, self.url)
    }
}

impl ApiEngine {
    /// How long a stream may be silent before it is given up.
    fn quiet(&self) -> Option<Duration> {
        if self.local { self.patience.quiet } else { Some(Duration::from_secs(90)) }
    }

    fn client(&self) -> reqwest::Client {
        let mut builder = reqwest::Client::builder().connect_timeout(Duration::from_secs(15)).user_agent(concat!("Catbot/", env!("CARGO_PKG_VERSION")));
        if let Some(quiet) = self.quiet() {
            builder = builder.read_timeout(quiet);
        }
        if self.url.starts_with("http://127.0.0.1") || self.url.starts_with("http://localhost") {
            // What stays on this computer never goes through a proxy.
            builder = builder.no_proxy();
        }
        builder.build().unwrap_or_default()
    }

    /// Words from outside, without the key in them.
    fn clean(&self, words: &str) -> String {
        match self.key.as_deref().filter(|k| !k.is_empty()) {
            Some(key) => words.replace(key, "[key]"),
            None => words.to_string(),
        }
    }
}

pub struct ApiDriver {
    engine: ApiEngine,
}

impl ApiDriver {
    pub fn new(engine: ApiEngine) -> Self {
        Self { engine }
    }
}

#[async_trait]
impl EngineDriver for ApiDriver {
    fn engine_id(&self) -> &str {
        &self.engine.id
    }

    async fn run_turn(&self, turn: EngineTurn, links: TurnLinks) -> Result<EngineOutcome, EngineFailure> {
        let speaker = Speaker::new(links.observer.clone());
        let work = converse::converse(&self.engine, &turn, &speaker);
        match until_cancelled(&links.cancel, work).await {
            None => Err(EngineFailure::cancelled()),
            Some(done) => done.map_err(|mut failure| {
                failure.message = self.engine.clean(&failure.message);
                failure
            }),
        }
    }
}
