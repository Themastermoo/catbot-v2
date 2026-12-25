//! What waits and what runs (`chat_turn_queue`), what an AI keeps of a chat (`chat_sessions`), and
//! a chat's summary and size.

use chrono::{DateTime, Utc};
use rusqlite::{OptionalExtension, Row, params};
use serde::{Deserialize, Serialize};
use turn_port::TurnOrigin;
use uuid::Uuid;

use crate::{ChatHubError, SqliteChatHub, parse_dt};

/// A turn that waits or runs.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct QueuedTurn {
    pub turn_id: Uuid,
    pub thread_id: Uuid,
    pub bot_id: String,
    pub message_id: i64,
    pub running: bool,
    pub engine_id: Option<String>,
    pub model: Option<String>,
    pub origin: TurnOrigin,
    /// Goes on after a restart. A turn that another brick waits for does not: that brick asks again.
    pub survives: bool,
    /// What it had said when it was last saved.
    pub partial: String,
    pub created_at: DateTime<Utc>,
}

/// How full the model was at the chat's last turn.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct ContextReading {
    pub used: u32,
    pub limit: Option<u32>,
    pub engine_id: String,
    pub model: String,
}

const COLUMNS: &str = "turn_id, thread_id, bot_id, message_id, state, engine_id, model, origin_json, survives, partial, created_at";

fn row(r: &Row<'_>) -> rusqlite::Result<QueuedTurn> {
    Ok(QueuedTurn {
        turn_id: Uuid::parse_str(&r.get::<_, String>(0)?).unwrap_or_default(),
        thread_id: Uuid::parse_str(&r.get::<_, String>(1)?).unwrap_or_default(),
        bot_id: r.get(2)?,
        message_id: r.get(3)?,
        running: r.get::<_, String>(4)? == "running",
        engine_id: r.get(5)?,
        model: r.get(6)?,
        origin: serde_json::from_str(&r.get::<_, String>(7)?).unwrap_or_default(),
        survives: r.get(8)?,
        partial: r.get(9)?,
        created_at: parse_dt(&r.get::<_, String>(10)?),
    })
}

impl SqliteChatHub {
    pub(crate) fn enqueue(&self, turn: &QueuedTurn) -> Result<(), ChatHubError> {
        self.ledger.lock().unwrap().connection().execute(
            "INSERT INTO chat_turn_queue (turn_id, thread_id, bot_id, message_id, state, engine_id, model, origin_json, survives, created_at)
             VALUES (?1, ?2, ?3, ?4, 'queued', ?5, ?6, ?7, ?8, ?9)",
            params![
                turn.turn_id.to_string(),
                turn.thread_id.to_string(),
                turn.bot_id,
                turn.message_id,
                turn.engine_id,
                turn.model,
                serde_json::to_string(&turn.origin).unwrap_or_else(|_| "{\"from\":\"person\"}".into()),
                turn.survives,
                turn.created_at.to_rfc3339(),
            ],
        )?;
        Ok(())
    }

    /// Everything that waits or runs, oldest first.
    pub(crate) fn queue(&self) -> Result<Vec<QueuedTurn>, ChatHubError> {
        let guard = self.ledger.lock().unwrap();
        let mut stmt = guard.connection().prepare(&format!("SELECT {COLUMNS} FROM chat_turn_queue ORDER BY seq"))?;
        let rows = stmt.query_map([], row)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Takes the chat's oldest waiting turn and marks it running.
    pub(crate) fn take_next(&self, thread_id: Uuid) -> Result<Option<QueuedTurn>, ChatHubError> {
        let guard = self.ledger.lock().unwrap();
        let conn = guard.connection();
        let next = conn
            .query_row(
                &format!("SELECT {COLUMNS} FROM chat_turn_queue WHERE thread_id = ?1 AND state = 'queued' ORDER BY seq LIMIT 1"),
                params![thread_id.to_string()],
                row,
            )
            .optional()?;
        if let Some(turn) = &next {
            conn.execute("UPDATE chat_turn_queue SET state = 'running' WHERE turn_id = ?1", params![turn.turn_id.to_string()])?;
        }
        Ok(next)
    }

    /// Takes a turn out while it still waits. None: it runs, or it is done.
    pub(crate) fn unqueue(&self, turn_id: Uuid) -> Result<Option<QueuedTurn>, ChatHubError> {
        let guard = self.ledger.lock().unwrap();
        let conn = guard.connection();
        let id = turn_id.to_string();
        let found =
            conn.query_row(&format!("SELECT {COLUMNS} FROM chat_turn_queue WHERE turn_id = ?1 AND state = 'queued'"), params![id], row).optional()?;
        if found.is_some() {
            conn.execute("DELETE FROM chat_turn_queue WHERE turn_id = ?1", params![id])?;
        }
        Ok(found)
    }

    pub(crate) fn turn_done(&self, turn_id: Uuid) -> Result<(), ChatHubError> {
        self.ledger.lock().unwrap().connection().execute("DELETE FROM chat_turn_queue WHERE turn_id = ?1", params![turn_id.to_string()])?;
        Ok(())
    }

    /// Keeps what a running turn has said, in case Catbot is closed.
    pub(crate) fn save_partial(&self, turn_id: Uuid, text: &str) -> Result<(), ChatHubError> {
        self.ledger
            .lock()
            .unwrap()
            .connection()
            .execute("UPDATE chat_turn_queue SET partial = ?1 WHERE turn_id = ?2", params![text, turn_id.to_string()])?;
        Ok(())
    }

    // ---- what an AI keeps of the chat ----

    /// The AI's own conversation and the last message it holds.
    pub(crate) fn session(&self, thread_id: Uuid, engine_id: &str) -> Result<Option<(String, i64)>, ChatHubError> {
        let guard = self.ledger.lock().unwrap();
        Ok(guard
            .connection()
            .query_row(
                "SELECT session_id, through FROM chat_sessions WHERE thread_id = ?1 AND engine_id = ?2",
                params![thread_id.to_string(), engine_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?)
    }

    pub(crate) fn save_session(&self, thread_id: Uuid, engine_id: &str, session_id: &str, through: i64) -> Result<(), ChatHubError> {
        self.ledger.lock().unwrap().connection().execute(
            "INSERT INTO chat_sessions (thread_id, engine_id, session_id, through) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(thread_id, engine_id) DO UPDATE SET session_id = excluded.session_id, through = excluded.through",
            params![thread_id.to_string(), engine_id, session_id, through],
        )?;
        Ok(())
    }

    /// The AI ended without a conversation that can go on: its next turn starts a new one.
    pub(crate) fn forget_session(&self, thread_id: Uuid, engine_id: &str) -> Result<(), ChatHubError> {
        self.ledger
            .lock()
            .unwrap()
            .connection()
            .execute("DELETE FROM chat_sessions WHERE thread_id = ?1 AND engine_id = ?2", params![thread_id.to_string(), engine_id])?;
        Ok(())
    }

    // ---- the summary, and how full the chat is ----

    /// The chat's summary and the last message it covers.
    pub fn summary(&self, thread_id: Uuid) -> Result<Option<(String, i64)>, ChatHubError> {
        let guard = self.ledger.lock().unwrap();
        let found: Option<(Option<String>, i64)> = guard
            .connection()
            .query_row("SELECT summary, summary_through FROM chat_threads WHERE thread_id = ?1", params![thread_id.to_string()], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?;
        Ok(found.and_then(|(text, through)| Some((text?, through))))
    }

    /// From now on this summary stands in for the messages up to `through`. The AIs start their own
    /// conversations again from it.
    pub fn save_summary(&self, thread_id: Uuid, summary: &str, through: i64) -> Result<(), ChatHubError> {
        let mut guard = self.ledger.lock().unwrap();
        let tx = guard.connection_mut().transaction()?;
        let id = thread_id.to_string();
        tx.execute("UPDATE chat_threads SET summary = ?1, summary_through = ?2, context_json = NULL WHERE thread_id = ?3", params![summary, through, id])?;
        tx.execute("DELETE FROM chat_sessions WHERE thread_id = ?1", params![id])?;
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn save_reading(&self, thread_id: Uuid, reading: Option<&ContextReading>) -> Result<(), ChatHubError> {
        let json = reading.and_then(|r| serde_json::to_string(r).ok());
        self.ledger
            .lock()
            .unwrap()
            .connection()
            .execute("UPDATE chat_threads SET context_json = ?1 WHERE thread_id = ?2", params![json, thread_id.to_string()])?;
        Ok(())
    }

    pub(crate) fn reading(&self, thread_id: Uuid) -> Result<Option<ContextReading>, ChatHubError> {
        let guard = self.ledger.lock().unwrap();
        let json: Option<String> = guard
            .connection()
            .query_row("SELECT context_json FROM chat_threads WHERE thread_id = ?1", params![thread_id.to_string()], |r| r.get(0))
            .optional()?
            .flatten();
        Ok(json.and_then(|j| serde_json::from_str(&j).ok()))
    }
}
