//! The three ways a chat API is asked. Each builds its own form of the chat and reads its own stream.

mod anthropic;
mod ollama;
mod openai;

use base64::Engine as _;
use engine_port::{EngineMessage, EngineTurn};

use crate::round::{Allowed, Failure, Round, Sink};
use crate::{ApiEngine, ApiKind};

/// What stands where a picture was, for a model that reads only text.
const NO_PICTURE: &str = "[A picture was attached here, but this model can only read text, so it was left out. Say so if it matters.]";

pub struct Request<'a> {
    pub engine: &'a ApiEngine,
    pub client: &'a reqwest::Client,
    pub turn: &'a EngineTurn,
    /// The chat, with what this run added to it.
    pub messages: &'a [EngineMessage],
    /// Which of `messages` the pictures belong to.
    pub pictured: Option<usize>,
    pub allowed: Allowed,
}

impl Request<'_> {
    fn pictures(&self, at: usize) -> bool {
        self.pictured == Some(at) && !self.turn.images.is_empty()
    }
}

pub async fn ask(request: &Request<'_>, sink: &Sink<'_>) -> Result<Round, Failure> {
    match request.engine.kind {
        ApiKind::OpenAi => openai::ask(request, sink).await,
        ApiKind::Anthropic => anthropic::ask(request, sink).await,
        ApiKind::Ollama => ollama::ask(request, sink).await,
    }
}

fn base64_of(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}
