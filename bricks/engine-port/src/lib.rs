//! `engine.turn/v1`: one AI runs one turn. Types and traits only: no program, no HTTP, no storage.
//!
//! A driver ([`EngineDriver`]) gets the turn ([`EngineTurn`]) and the lines back to the host
//! ([`TurnLinks`]): who watches, who answers questions, how it is stopped and how it is steered.

use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;
use tokio::sync::watch;
use turn_port::{ApprovalAskPort, DenyAll, NoObserver, ToolDef, TurnObserver};
use uuid::Uuid;

pub const CONTRACT: &str = "engine.turn/v1";

/// How freely the bot works. A word nobody knows means `Default`: it asks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ApprovalMode {
    #[default]
    Default,
    AcceptEdits,
    Auto,
    Plan,
    BypassPermissions,
}

impl ApprovalMode {
    pub fn parse(word: &str) -> Self {
        match word.trim() {
            "acceptEdits" => Self::AcceptEdits,
            "auto" => Self::Auto,
            "plan" => Self::Plan,
            "bypassPermissions" => Self::BypassPermissions,
            _ => Self::Default,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::AcceptEdits => "acceptEdits",
            Self::Auto => "auto",
            Self::Plan => "plan",
            Self::BypassPermissions => "bypassPermissions",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EngineToolCall {
    pub id: String,
    pub name: String,
    pub arguments: Value,
}

/// One message of the chat. Each driver puts tool calls and results in its API's own form.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "role", rename_all = "snake_case")]
pub enum EngineMessage {
    User { text: String },
    Assistant {
        text: String,
        #[serde(default)]
        tool_calls: Vec<EngineToolCall>,
    },
    /// What a tool answered. It follows the `Assistant` message that called it.
    ToolResult { call_id: String, name: String, ok: bool, text: String },
}

impl EngineMessage {
    pub fn user(text: impl Into<String>) -> Self {
        Self::User { text: text.into() }
    }
    pub fn assistant(text: impl Into<String>) -> Self {
        Self::Assistant { text: text.into(), tool_calls: Vec::new() }
    }
}

/// A picture with the person's newest message.
#[derive(Clone, PartialEq, Eq)]
pub struct TurnImage {
    pub name: String,
    pub mime: String,
    pub bytes: Arc<[u8]>,
}

impl std::fmt::Debug for TurnImage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "TurnImage({}, {}, {} bytes)", self.name, self.mime, self.bytes.len())
    }
}

/// The bot's own folder, and the others it may use.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Folders {
    pub workspace: PathBuf,
    pub writable: Vec<PathBuf>,
    /// Read, never changed, at any approval level.
    pub read_only: Vec<PathBuf>,
}

/// A conversation that an account program keeps itself. It belongs to one AI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EngineSession {
    pub engine_id: String,
    pub id: String,
}

/// Where an account program reaches Catbot's own tools: MCP over HTTP (JSON-RPC by POST) on this
/// computer, with `Authorization: Bearer <key>`. The key is good for one turn.
#[derive(Clone, PartialEq, Eq)]
pub struct ToolsDoor {
    pub url: String,
    pub key: String,
}

impl std::fmt::Debug for ToolsDoor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "ToolsDoor({})", self.url)
    }
}

#[derive(Debug, Clone)]
pub struct EngineTurn {
    pub turn_id: Uuid,
    pub thread_id: Option<Uuid>,
    pub bot_id: String,
    /// Empty: the AI's own default.
    pub model: String,
    pub effort: Option<String>,
    pub mode: ApprovalMode,
    /// The bot's standing instructions (the system prompt).
    pub instructions: String,
    /// The whole chat, oldest first, ending with what the AI must answer.
    pub messages: Vec<EngineMessage>,
    pub images: Vec<TurnImage>,
    /// For the chat APIs, which call tools through [`EngineOutcome::tool_calls`].
    pub tools: Vec<ToolDef>,
    /// For the account programs, which call tools themselves.
    pub tools_door: Option<ToolsDoor>,
    pub folders: Folders,
    /// Carry on this conversation. A driver that can't starts a new one with the whole chat.
    pub session: Option<EngineSession>,
    /// The most tokens in the answer. None: the driver's own.
    pub max_tokens: Option<u32>,
    /// How many tokens the model may hold, where the driver can set it (Ollama).
    pub max_context: Option<u32>,
    /// A one-off question of Catbot's own (a chat's name, a summary): the AI gets no tools, reads no
    /// files and asks nobody. A driver that can't promise that refuses.
    pub bare: bool,
}

impl EngineTurn {
    pub fn new(turn_id: Uuid, bot_id: impl Into<String>, workspace: impl Into<PathBuf>) -> Self {
        Self {
            turn_id,
            thread_id: None,
            bot_id: bot_id.into(),
            model: String::new(),
            effort: None,
            mode: ApprovalMode::Default,
            instructions: String::new(),
            messages: Vec::new(),
            images: Vec::new(),
            tools: Vec::new(),
            tools_door: None,
            folders: Folders { workspace: workspace.into(), ..Folders::default() },
            session: None,
            max_tokens: None,
            max_context: None,
            bare: false,
        }
    }

    /// The person's newest message.
    pub fn last_user_text(&self) -> &str {
        self.messages
            .iter()
            .rev()
            .find_map(|m| match m {
                EngineMessage::User { text } => Some(text.as_str()),
                _ => None,
            })
            .unwrap_or_default()
    }
}

type SteerFuture = Pin<Box<dyn Future<Output = bool> + Send>>;
type SteerFn = Arc<dyn Fn(String) -> SteerFuture + Send + Sync>;

/// Words put into a running turn. The caller keeps a copy and sends; a driver that can take words
/// opens it while it runs.
#[derive(Clone, Default)]
pub struct Steering(Arc<Mutex<Option<SteerFn>>>);

impl Steering {
    /// True when the running AI took the words. False: keep them for the next turn.
    pub async fn send(&self, text: impl Into<String>) -> bool {
        let take = self.0.lock().unwrap_or_else(|e| e.into_inner()).clone();
        match take {
            Some(take) => take(text.into()).await,
            None => false,
        }
    }

    /// For drivers: takes words until the returned guard is dropped.
    pub fn open<F, Fut>(&self, take: F) -> SteeringOpen
    where
        F: Fn(String) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = bool> + Send + 'static,
    {
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(move |text| Box::pin(take(text))));
        SteeringOpen(self.clone())
    }
}

pub struct SteeringOpen(Steering);
impl Drop for SteeringOpen {
    fn drop(&mut self) {
        self.0.0.lock().unwrap_or_else(|e| e.into_inner()).take();
    }
}

/// The lines between a running turn and the host.
#[derive(Clone)]
pub struct TurnLinks {
    pub observer: Arc<dyn TurnObserver>,
    /// Asked for every step that needs a yes. The driver remembers no answer: "for this turn" and
    /// "always" belong to whoever keeps the rules. A stopped turn drops the question.
    pub asks: Arc<dyn ApprovalAskPort>,
    pub cancel: watch::Receiver<bool>,
    pub steering: Steering,
}

impl TurnLinks {
    pub fn new(observer: Arc<dyn TurnObserver>, asks: Arc<dyn ApprovalAskPort>, cancel: watch::Receiver<bool>) -> Self {
        Self { observer, asks, cancel, steering: Steering::default() }
    }

    /// Nobody watches and nobody answers: every question is refused.
    pub fn quiet(cancel: watch::Receiver<bool>) -> Self {
        Self::new(Arc::new(NoObserver), Arc::new(DenyAll), cancel)
    }
}

/// Tokens a turn used.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EngineUsage {
    /// Everything sent to the model, the cached part included.
    pub prompt_tokens: u32,
    pub cached_prompt_tokens: u32,
    pub completion_tokens: u32,
    /// The AI didn't say: guessed from the text.
    pub estimated: bool,
}

impl EngineUsage {
    pub fn add(&mut self, other: EngineUsage) {
        self.prompt_tokens = self.prompt_tokens.saturating_add(other.prompt_tokens);
        self.cached_prompt_tokens = self.cached_prompt_tokens.saturating_add(other.cached_prompt_tokens);
        self.completion_tokens = self.completion_tokens.saturating_add(other.completion_tokens);
        self.estimated |= other.estimated;
    }

    /// About four bytes a token.
    pub fn guess(sent: usize, written: usize) -> Self {
        Self { prompt_tokens: sent.div_ceil(4) as u32, completion_tokens: written.div_ceil(4) as u32, estimated: true, ..Self::default() }
    }
}

/// How full the model was at its latest call, as far as the AI says.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextFill {
    pub used_tokens: Option<u32>,
    pub limit_tokens: Option<u32>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct EngineOutcome {
    /// The same words the observer got as `Text`, in one piece.
    pub text: String,
    /// Not empty (chat APIs only): run these, add the `Assistant` message and a `ToolResult` for
    /// each, and run the driver again.
    pub tool_calls: Vec<EngineToolCall>,
    pub usage: EngineUsage,
    pub context: ContextFill,
    /// Give this back with the chat's next turn on the same AI.
    pub session: Option<EngineSession>,
    /// The model that answered, as far as the AI says.
    pub model: String,
    /// `stop`, `length`, `refusal`, …; `stalled`: it said what it would do next and never did it.
    pub stop_reason: Option<String>,
    pub cost_usd: Option<f64>,
    /// The model reads only text, so it was not shown the turn's pictures.
    pub pictures_left_out: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FailureKind {
    NotInstalled,
    NotSignedIn,
    /// Out of usage, credit or quota, or told to slow down.
    Limit,
    /// Not reached, or it failed on its side.
    Unavailable,
    /// The answer stopped partway.
    Broken,
    /// The chat is longer than the model holds.
    TooLong,
    Cancelled,
    Failed,
}

/// Why a turn has no answer, in words for the person. It never holds a key.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("{message}")]
pub struct EngineFailure {
    pub kind: FailureKind,
    pub message: String,
    /// When a limit lifts, if the AI said.
    pub lifts_at: Option<DateTime<Utc>>,
    /// For `TooLong`: how many tokens the model holds, if the AI said.
    pub holds_tokens: Option<u32>,
    /// The conversation as far as it got (a stop, a late error): the next turn can carry it on.
    pub session: Option<EngineSession>,
}

impl EngineFailure {
    pub fn new(kind: FailureKind, message: impl Into<String>) -> Self {
        Self { kind, message: message.into(), lifts_at: None, holds_tokens: None, session: None }
    }
    pub fn cancelled() -> Self {
        Self::new(FailureKind::Cancelled, "stopped")
    }
    pub fn with_session(mut self, session: Option<EngineSession>) -> Self {
        self.session = session;
        self
    }
}

#[async_trait]
pub trait EngineDriver: Send + Sync {
    fn engine_id(&self) -> &str;
    /// Runs the turn to its end. When `links.cancel` turns true it stops its program and answers
    /// `Cancelled`; what was said so far has already gone to the observer.
    async fn run_turn(&self, turn: EngineTurn, links: TurnLinks) -> Result<EngineOutcome, EngineFailure>;
}

/// Told what each turn used, by the AI that ran it.
pub trait UsageSink: Send + Sync {
    fn used(&self, bot_id: &str, engine_id: &str, model: &str, usage: EngineUsage);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_unknown_approval_word_asks() {
        assert_eq!(ApprovalMode::parse("full send"), ApprovalMode::Default);
        assert_eq!(ApprovalMode::parse("bypassPermissions"), ApprovalMode::BypassPermissions);
    }

    #[tokio::test]
    async fn words_reach_a_turn_only_while_it_takes_them() {
        let steering = Steering::default();
        assert!(!steering.send("too early").await);
        let open = steering.open(|text| async move { text == "now" });
        assert!(steering.send("now").await);
        drop(open);
        assert!(!steering.send("now").await);
    }

    #[test]
    fn a_door_never_shows_its_key() {
        let door = ToolsDoor { url: "http://127.0.0.1:1/mcp".into(), key: "very-secret".into() };
        assert!(!format!("{door:?}").contains("very-secret"));
    }
}
