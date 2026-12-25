//! Hand-offs as records (`team.handoffs/v1`): what the brick that keeps them and the brick that runs
//! them agree on.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::TeamPortError;

pub const HANDOFFS_CONTRACT: &str = "team.handoffs/v1";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HandoffState {
    Queued,
    Running,
    /// Its bot asked the person something and waits.
    WaitingForYes,
    Done,
    Failed,
    Stopped,
}

impl HandoffState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Running => "running",
            Self::WaitingForYes => "waiting_for_yes",
            Self::Done => "done",
            Self::Failed => "failed",
            Self::Stopped => "stopped",
        }
    }
    /// A word it does not know counts as stopped: it never holds a place in a queue.
    pub fn parse(text: &str) -> Self {
        match text {
            "queued" => Self::Queued,
            "running" => Self::Running,
            "waiting_for_yes" => Self::WaitingForYes,
            "done" => Self::Done,
            "failed" => Self::Failed,
            _ => Self::Stopped,
        }
    }
    pub fn ended(self) -> bool {
        matches!(self, Self::Done | Self::Failed | Self::Stopped)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HandoffKind {
    /// Work: the report comes back later.
    Delegate,
    /// A question: the bot that asks waits for the answer.
    Consult,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NewHandoff {
    pub task_id: Uuid,
    pub kind: HandoffKind,
    pub from_bot: String,
    pub to_bot: String,
    pub goal: String,
    pub context: Value,
    /// The chat and turn it was asked in. None: nobody waits for the report but the person.
    pub from_thread: Option<Uuid>,
    pub from_turn: Option<Uuid>,
    /// The hand-off whose work asked for this one.
    pub parent_id: Option<Uuid>,
    /// All hand-offs that one message brought share this.
    pub root_id: Uuid,
    /// One bot to another is 1.
    pub depth: u32,
    /// Go on in this chat (an earlier hand-off's).
    pub thread_id: Option<Uuid>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Handoff {
    #[serde(rename = "id")]
    pub task_id: Uuid,
    pub kind: HandoffKind,
    pub from_bot: String,
    pub to_bot: String,
    pub goal: String,
    pub context: Value,
    pub state: HandoffState,
    pub depth: u32,
    pub root_id: Uuid,
    pub parent_id: Option<Uuid>,
    pub from_thread: Option<Uuid>,
    pub from_turn: Option<Uuid>,
    /// Its own chat, once it has started.
    pub thread_id: Option<Uuid>,
    /// The turn that works on it now. None while it waits for hand-offs of its own.
    pub turn_id: Option<Uuid>,
    pub report: Option<String>,
    pub error: Option<String>,
    /// It ended without being finished, and can be run again.
    pub can_retry: bool,
    /// The bot that asked has its report.
    pub reported: bool,
    pub created_at: String,
    pub updated_at: String,
}

/// What changes in a hand-off. None leaves a field as it is.
#[derive(Debug, Clone, Default)]
pub struct HandoffChange {
    pub state: Option<HandoffState>,
    pub thread_id: Option<Uuid>,
    pub turn_id: Option<Option<Uuid>>,
    pub report: Option<String>,
    pub error: Option<Option<String>>,
    pub can_retry: Option<bool>,
    pub reported: Option<bool>,
}

/// The limits on hand-offs. The person can change them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct HandoffRules {
    /// No limit on depth and number.
    pub unlimited: bool,
    /// How deep a chain may go: one bot to another is 1.
    pub depth: u32,
    /// How many hand-offs one message may bring.
    pub replies: u32,
    /// The same two in channels, where a lead shares out work and the bots answer back.
    pub room_depth: u32,
    pub room_replies: u32,
    /// How many hand-offs one bot works on at once. The rest queue.
    pub per_bot: u32,
}

impl Default for HandoffRules {
    fn default() -> Self {
        Self { unlimited: false, depth: 3, replies: 6, room_depth: 6, room_replies: 12, per_bot: 2 }
    }
}

impl HandoffRules {
    pub fn checked(mut self) -> Self {
        self.depth = self.depth.clamp(1, 50);
        self.replies = self.replies.clamp(1, 200);
        self.room_depth = self.room_depth.clamp(1, 50);
        self.room_replies = self.room_replies.clamp(1, 200);
        self.per_bot = self.per_bot.clamp(1, 10);
        self
    }
}

pub trait HandoffRulesPort: Send + Sync {
    fn rules(&self) -> HandoffRules;
}

/// Keeps hand-offs. Runs nothing.
pub trait HandoffStorePort: HandoffRulesPort {
    fn set_rules(&self, rules: HandoffRules) -> Result<HandoffRules, TeamPortError>;
    /// Puts it in its bot's queue.
    fn add(&self, new: NewHandoff) -> Result<Handoff, TeamPortError>;
    fn get(&self, task_id: Uuid) -> Option<Handoff>;
    /// The hand-off a turn works on now.
    fn by_turn(&self, turn_id: Uuid) -> Option<Handoff>;
    /// Newest first.
    fn list(&self, limit: usize) -> Vec<Handoff>;
    fn of_root(&self, root_id: Uuid) -> Vec<Handoff>;
    /// Not yet ended, or ended with a report that its bot has not had.
    fn unsettled(&self) -> Vec<Handoff>;
    /// Takes the oldest queued ones whose bot has room, marks them running with a new turn, and
    /// answers them. Two callers never get the same one.
    fn claim(&self, per_bot: u32) -> Vec<Handoff>;
    /// None: there is no such hand-off, or it has ended and `change` would open it again
    /// without `Queued`.
    fn change(&self, task_id: Uuid, change: HandoffChange) -> Option<Handoff>;
    fn queue_words(&self, task_id: Uuid, text: &str);
    fn take_words(&self, task_id: Uuid) -> Vec<String>;
}
