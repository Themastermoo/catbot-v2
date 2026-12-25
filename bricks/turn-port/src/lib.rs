//! Contracts for running a bot's turn. Types and traits only: no engine, no storage, no HTTP.
//!
//! - `turn.run/v1` ([`TurnRunnerPort`]): run one bot's turn to its end. Chat provides it; hand-offs,
//!   channels, schedules and triggers use it, so they need not know chat.
//! - `turn.events/v1` ([`TurnEvent`], [`TurnObserver`]): what a turn does while it runs.
//! - `approval.ask/v1` ([`ApprovalAskPort`]): put a question to the person and wait for the answer.
//! - `bot.tools/v1` ([`ToolProviderPort`]): tools a brick gives to bots, on any AI.

use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;
use tokio::sync::watch;
use uuid::Uuid;

pub const RUN_CONTRACT: &str = "turn.run/v1";
pub const EVENTS_CONTRACT: &str = "turn.events/v1";
pub const ASK_CONTRACT: &str = "approval.ask/v1";
pub const TOOLS_CONTRACT: &str = "bot.tools/v1";

/// What a turn does, in the order it happens. Text and thinking come as additions, never repeats.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum TurnEvent {
    Text { delta: String },
    Thinking { delta: String },
    ToolStarted { call_id: String, tool: String, summary: String, args: Value },
    ToolFinished { call_id: String, ok: bool, preview: String },
    /// Something the person should know: a fallback AI took over, a chat was compacted.
    Notice { text: String },
    Usage { prompt_tokens: u32, cached_prompt_tokens: u32, completion_tokens: u32 },
}

pub trait TurnObserver: Send + Sync {
    fn on_event(&self, event: TurnEvent);
}

/// For callers that do not watch.
pub struct NoObserver;
impl TurnObserver for NoObserver {
    fn on_event(&self, _event: TurnEvent) {}
}

/// A question to the person. With `choices`, the answer is one of them or words of their own.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalAsk {
    pub ask_id: Uuid,
    pub turn_id: Uuid,
    pub thread_id: Option<Uuid>,
    pub bot_id: String,
    /// The kind that "Always allow" would allow, such as `shell.run` or `fs.write`.
    pub action_kind: String,
    pub summary: String,
    /// Exactly what would run or change, in full.
    pub detail: String,
    #[serde(default)]
    pub choices: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "answer", rename_all = "snake_case")]
pub enum ApprovalAnswer {
    AllowOnce,
    AllowTurn,
    Always,
    Deny { reason: Option<String> },
    Choice { text: String },
}

impl ApprovalAnswer {
    pub fn allows(&self) -> bool {
        matches!(self, Self::AllowOnce | Self::AllowTurn | Self::Always)
    }
}

/// Waits until the person answers. An implementation that breaks, closes or loses the question
/// answers `Deny`; it never answers for the person.
#[async_trait]
pub trait ApprovalAskPort: Send + Sync {
    async fn ask(&self, ask: ApprovalAsk) -> ApprovalAnswer;
}

/// Denies every question. For places with nobody to ask.
pub struct DenyAll;
#[async_trait]
impl ApprovalAskPort for DenyAll {
    async fn ask(&self, _ask: ApprovalAsk) -> ApprovalAnswer {
        ApprovalAnswer::Deny { reason: Some("nobody is here to answer".into()) }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolDef {
    pub name: String,
    pub description: String,
    /// JSON Schema of the arguments.
    pub parameters: Value,
}

/// Whose turn a tool runs in, and how freely.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolContext {
    pub bot_id: String,
    pub thread_id: Option<Uuid>,
    pub turn_id: Uuid,
    /// `default`, `acceptEdits`, `plan` or `bypassPermissions`.
    pub approval_mode: String,
    pub workspace_dir: PathBuf,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolOutput {
    pub ok: bool,
    pub text: String,
    /// Files the tool put on the Asset Bus, to show in the chat.
    #[serde(default)]
    pub assets: Vec<Uuid>,
}

impl ToolOutput {
    pub fn ok(text: impl Into<String>) -> Self {
        Self { ok: true, text: text.into(), assets: Vec::new() }
    }
    pub fn failed(text: impl Into<String>) -> Self {
        Self { ok: false, text: text.into(), assets: Vec::new() }
    }
}

/// Tools a brick gives to bots. `tools` lists only those this bot may use now. The provider asks
/// for approval itself, through [`ApprovalAskPort`], before anything that needs it.
#[async_trait]
pub trait ToolProviderPort: Send + Sync {
    fn provider_id(&self) -> &str;
    async fn tools(&self, ctx: &ToolContext) -> Vec<ToolDef>;
    async fn call(&self, ctx: &ToolContext, tool: &str, args: &Value) -> ToolOutput;
}

/// Who or what started a turn.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "from", rename_all = "snake_case")]
pub enum TurnOrigin {
    #[default]
    Person,
    Handoff { task_id: Uuid, from_bot: String },
    Channel { channel_id: String },
    Schedule { job_id: Uuid },
    Trigger { trigger_id: Uuid },
    Burst { parent_thread: Uuid },
}

pub struct TurnRequest {
    /// Chosen by the caller, so it can stop or steer the turn.
    pub turn_id: Uuid,
    pub bot_id: String,
    /// None: the bot's own default chat for this origin.
    pub thread_id: Option<Uuid>,
    pub text: String,
    pub attachments: Vec<Uuid>,
    pub origin: TurnOrigin,
    pub engine_id: Option<String>,
    pub model: Option<String>,
    pub cancel: watch::Receiver<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnOutcome {
    pub turn_id: Uuid,
    pub thread_id: Uuid,
    pub message_id: i64,
    pub reply: String,
    pub engine_id: String,
    pub model: String,
    /// The person stopped it, or it ran out of steps.
    pub stopped_early: bool,
}

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum TurnError {
    #[error("no bot '{0}'")]
    UnknownBot(String),
    #[error("no chat '{0}'")]
    UnknownThread(Uuid),
    #[error("stopped")]
    Stopped,
    #[error("{0}")]
    Failed(String),
}

#[async_trait]
pub trait TurnRunnerPort: Send + Sync {
    async fn run_turn(&self, req: TurnRequest, observer: Arc<dyn TurnObserver>) -> Result<TurnOutcome, TurnError>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_and_answers_keep_their_wire_shape() {
        let ev = serde_json::to_value(TurnEvent::Text { delta: "hi".into() }).unwrap();
        assert_eq!(ev, serde_json::json!({ "type": "text", "delta": "hi" }));
        let a: ApprovalAnswer = serde_json::from_str(r#"{"answer":"allow_turn"}"#).unwrap();
        assert!(a.allows());
        assert!(!ApprovalAnswer::Choice { text: "Paris".into() }.allows());
    }

    #[tokio::test]
    async fn with_nobody_to_ask_the_answer_is_deny() {
        let ask = ApprovalAsk {
            ask_id: Uuid::new_v4(), turn_id: Uuid::new_v4(), thread_id: None, bot_id: "a".into(),
            action_kind: "shell.run".into(), summary: "Run ls".into(), detail: "ls".into(), choices: vec![],
        };
        assert!(!DenyAll.ask(ask).await.allows());
    }
}
