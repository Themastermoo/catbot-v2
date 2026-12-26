//! Bots, chats and turns (`chat.hub/v1`, `turn.run/v1`).
//!
//! [`SqliteChatHub`] keeps the `chat` SQL block: bots, teams, chats, messages, the queue and what
//! each turn changed. [`TurnRunner`] runs turns over it, one at a time in a chat. What the runner
//! needs from outside is in [`links`]: an AI, tools, questions, and the host.

mod bots;
pub mod links;
mod queue;
pub mod runner;
mod schema;
mod teams;
mod threads;
pub mod titles;
mod turn_changes;
mod v1_import;

use std::sync::{Arc, Mutex};

use chrono::{DateTime, Utc};
use sql_ledger::SqlLedger;
use thiserror::Error;
use uuid::Uuid;

pub use bots::{BotProfile, FallbackEntry, FolderAccess};
pub use runner::{NewTurn, RunnerLinks, RunnerSettings, Submitted, TurnRunner, TurnRunnerHandle};
pub use schema::{SQL_BLOCK_ID, migrations};
pub use teams::{BotTeam, TeamEdit};
pub use threads::{ChatAttachment, ChatHit, ChatMessage, ChatThread, NewMessage, ThreadPatch, ToolTraceItem};
pub use turn_changes::{ThreadCheckpoint, UndoOutcome};
pub use v1_import::{V1AttachmentInfo, V1HistoryImportSummary, V1ImportSummary};

pub const CONTRACT: &str = "chat.hub/v1";

#[derive(Debug, Error)]
pub enum ChatHubError {
    #[error("ledger error: {0}")]
    Ledger(#[from] sql_ledger::LedgerError),
    #[error("sqlite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("unknown bot '{0}'")]
    UnknownBot(String),
    #[error("unknown thread '{0}'")]
    UnknownThread(Uuid),
    #[error("There is no such team.")]
    UnknownTeam,
    #[error("There is no such message.")]
    UnknownMessage,
    /// The person asked for something that can't be done now, in words for them.
    #[error("{0}")]
    Refused(String),
    #[error("v1 database not found at '{0}'")]
    V1NotFound(String),
}

/// The store of bots, chats and messages.
pub struct SqliteChatHub {
    pub(crate) ledger: Arc<Mutex<SqlLedger>>,
}

impl SqliteChatHub {
    pub fn new(ledger: Arc<Mutex<SqlLedger>>) -> Result<Self, ChatHubError> {
        ledger.lock().unwrap().apply_migrations(&migrations())?;
        let hub = Self { ledger };
        hub.seed_defaults_if_empty()?;
        Ok(hub)
    }
}

pub(crate) fn parse_dt(s: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(s)
        .map(|d| d.with_timezone(&Utc))
        .unwrap_or_else(|_| Utc::now())
}
