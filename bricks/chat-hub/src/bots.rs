//! The bots. Their teams are in [`crate::teams`].

use std::path::PathBuf;

use chrono::{DateTime, Utc};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{ChatHubError, SqliteChatHub, parse_dt};

/// An AI that takes over when the bot's own can't answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FallbackEntry {
    pub engine: String,
    #[serde(default)]
    pub model: Option<String>,
}

/// A folder besides the bot's own.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FolderAccess {
    pub path: PathBuf,
    /// `"read"` or `"write"`. Read-only folders stay read-only at every approval level.
    #[serde(default = "default_read_mode")]
    pub mode: String,
}

fn default_read_mode() -> String {
    "read".to_string()
}

fn default_mark() -> String {
    "cat-head".to_string()
}

fn default_engine_id() -> String {
    "ollama".to_string()
}

fn default_approval_mode() -> String {
    "default".to_string()
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BotProfile {
    pub bot_id: String,
    pub name: String,
    pub title: String,
    pub instructions: String,
    pub default_slot_id: Option<String>,
    pub color: String,
    #[serde(default = "default_mark")]
    pub mark: String,
    #[serde(default)]
    pub team_id: Option<String>,
    #[serde(default = "default_engine_id")]
    pub engine_id: String,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub effort: Option<String>,
    #[serde(default = "default_approval_mode")]
    pub approval_mode: String,
    #[serde(default)]
    pub workspace_dir: Option<String>,
    #[serde(default)]
    pub extra_folders: Vec<FolderAccess>,
    #[serde(default = "default_true")]
    pub codex_access: bool,
    #[serde(default)]
    pub backups: Vec<FallbackEntry>,
    #[serde(default)]
    pub v2_customized: bool,
    /// "Memory per chat" for a model on this computer, in tokens. None: Catbot's own size.
    #[serde(default)]
    pub context_tokens: Option<u32>,
    /// The person's own picture for it, on the Asset Bus. None: the drawn `mark`.
    #[serde(default)]
    pub picture: Option<Uuid>,
    pub source: String,
    pub updated_at: DateTime<Utc>,
}

impl SqliteChatHub {
    pub(crate) fn seed_defaults_if_empty(&self) -> Result<(), ChatHubError> {
        let count: i64 = {
            let guard = self.ledger.lock().unwrap();
            guard
                .connection()
                .query_row("SELECT COUNT(*) FROM bot_profiles", [], |r| r.get(0))?
        };
        if count > 0 {
            return Ok(());
        }
        let defaults = [(
            "moxie",
            "Moxie",
            "Chief of Staff & Coordinator",
            "You are Moxie, your Chief of Staff. Track projects, coordinate bot hand-offs, keep notes crisp, and delegate specialized tasks clearly.",
            "teal",
            "robot-head",
        )];
        for (id, name, title, instr, color, mark) in defaults {
            self.upsert_bot(BotProfile {
                bot_id: id.into(),
                name: name.into(),
                title: title.into(),
                instructions: instr.into(),
                default_slot_id: None,
                color: color.into(),
                mark: mark.into(),
                team_id: None,
                engine_id: "ollama".into(),
                model: None,
                effort: None,
                approval_mode: "default".into(),
                workspace_dir: None,
                extra_folders: Vec::new(),
                codex_access: true,
                backups: Vec::new(),
                v2_customized: false,
                context_tokens: None,
                picture: None,
                source: "v2-default".into(),
                updated_at: Utc::now(),
            })?;
        }
        Ok(())
    }

    pub fn upsert_bot(&self, mut bot: BotProfile) -> Result<BotProfile, ChatHubError> {
        bot.updated_at = Utc::now();
        if bot.mark.trim().is_empty() {
            bot.mark = default_mark();
        }
        if bot.engine_id.trim().is_empty() {
            bot.engine_id = default_engine_id();
        }
        if bot.approval_mode.trim().is_empty() {
            bot.approval_mode = default_approval_mode();
        }
        let team_id = bot.team_id.clone();
        let extra_json = serde_json::to_string(&bot.extra_folders).unwrap_or_else(|_| "[]".into());
        let backups_json = serde_json::to_string(&bot.backups).unwrap_or_else(|_| "[]".into());
        let mut reset_sessions = false;
        {
            struct PersonaSnapshot {
                name: String,
                title: String,
                instructions: String,
                approval_mode: String,
                workspace_dir: Option<String>,
                extra_folders_json: String,
                codex_access: i64,
            }
            let guard = self.ledger.lock().unwrap();
            let prev: Option<PersonaSnapshot> = guard
                .connection()
                .query_row(
                    "SELECT name, title, instructions, approval_mode, workspace_dir, extra_folders_json, codex_access
                     FROM bot_profiles WHERE bot_id = ?1",
                    params![bot.bot_id],
                    |r| {
                        Ok(PersonaSnapshot {
                            name: r.get(0)?,
                            title: r.get(1)?,
                            instructions: r.get(2)?,
                            approval_mode: r.get(3)?,
                            workspace_dir: r.get(4)?,
                            extra_folders_json: r.get(5)?,
                            codex_access: r.get(6)?,
                        })
                    },
                )
                .optional()?;
            if let Some(p) = prev {
                let effective_ws = bot.workspace_dir.as_ref().or(p.workspace_dir.as_ref());
                let new_codex = if bot.codex_access { 1i64 } else { 0i64 };
                if p.name != bot.name
                    || p.title != bot.title
                    || p.instructions != bot.instructions
                    || p.approval_mode != bot.approval_mode
                    || p.workspace_dir.as_ref() != effective_ws
                    || p.extra_folders_json != extra_json
                    || p.codex_access != new_codex
                {
                    reset_sessions = true;
                }
            }
            guard.connection().execute(
                "INSERT INTO bot_profiles
                 (bot_id, name, title, instructions, default_slot_id, color, mark,
                  engine_id, model, effort, approval_mode, workspace_dir,
                  extra_folders_json, codex_access, backups_json, v2_customized,
                  source, updated_at, context_tokens, picture_asset)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, NULLIF(?19, 0), ?20)
                 ON CONFLICT(bot_id) DO UPDATE SET
                   name = excluded.name,
                   title = excluded.title,
                   instructions = excluded.instructions,
                   default_slot_id = COALESCE(excluded.default_slot_id, bot_profiles.default_slot_id),
                   color = excluded.color,
                   mark = excluded.mark,
                   engine_id = excluded.engine_id,
                   model = excluded.model,
                   effort = excluded.effort,
                   approval_mode = excluded.approval_mode,
                   workspace_dir = COALESCE(excluded.workspace_dir, bot_profiles.workspace_dir),
                   extra_folders_json = excluded.extra_folders_json,
                   codex_access = excluded.codex_access,
                   backups_json = excluded.backups_json,
                   v2_customized = excluded.v2_customized,
                   context_tokens = CASE WHEN ?19 IS NULL THEN bot_profiles.context_tokens ELSE excluded.context_tokens END,
                   source = excluded.source,
                   picture_asset = excluded.picture_asset,
                   updated_at = excluded.updated_at",
                params![
                    bot.bot_id,
                    bot.name,
                    bot.title,
                    bot.instructions,
                    bot.default_slot_id,
                    bot.color,
                    bot.mark,
                    bot.engine_id,
                    bot.model,
                    bot.effort,
                    bot.approval_mode,
                    bot.workspace_dir,
                    extra_json,
                    if bot.codex_access { 1i64 } else { 0i64 },
                    backups_json,
                    if bot.v2_customized { 1i64 } else { 0i64 },
                    bot.source,
                    bot.updated_at.to_rfc3339(),
                    // None keeps what is set; 0 clears it.
                    bot.context_tokens,
                    bot.picture.map(|p| p.to_string())
                ],
            )?;
            if reset_sessions {
                // Stateful engines (Codex, ChatGPT plan, Claude Code, etc.) bake developer/system
                // instructions and permissions into their resumed session. Clearing cached session
                // IDs forces the next turn in any existing chat to start a fresh engine session
                // with the updated persona/permissions while replaying the chat history seamlessly.
                guard.connection().execute(
                    "DELETE FROM chat_sessions
                     WHERE thread_id IN (SELECT thread_id FROM chat_threads WHERE bot_id = ?1)",
                    params![bot.bot_id],
                )?;
            }
        }
        if let Some(tid) = team_id {
            if tid.trim().is_empty() {
                self.set_bot_team(&bot.bot_id, None)?;
                bot.team_id = None;
            } else {
                match self.set_bot_team(&bot.bot_id, Some(tid.trim())) {
                    // The team went meanwhile. The rest of what was saved still counts.
                    Err(ChatHubError::UnknownTeam) => {
                        self.set_bot_team(&bot.bot_id, None)?;
                        bot.team_id = None;
                    }
                    other => other?,
                }
            }
        }
        Ok(bot)
    }

    pub fn list_bots(&self) -> Result<Vec<BotProfile>, ChatHubError> {
        let guard = self.ledger.lock().unwrap();
        let mut stmt = guard.connection().prepare(
            "SELECT b.bot_id, b.name, b.title, b.instructions, b.default_slot_id, b.color, b.mark,
                    (SELECT m.team_id FROM bot_team_members m WHERE m.bot_id = b.bot_id LIMIT 1) AS team_id,
                    b.engine_id, b.model, b.effort, b.approval_mode, b.workspace_dir,
                    b.extra_folders_json, b.codex_access, b.backups_json, b.v2_customized,
                    b.source, b.updated_at, b.context_tokens, b.picture_asset
             FROM bot_profiles b ORDER BY b.name COLLATE NOCASE ASC",
        )?;
        let rows = stmt.query_map([], map_bot_row)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn get_bot(&self, bot_id: &str) -> Result<BotProfile, ChatHubError> {
        let guard = self.ledger.lock().unwrap();
        guard
            .connection()
            .query_row(
                "SELECT b.bot_id, b.name, b.title, b.instructions, b.default_slot_id, b.color, b.mark,
                        (SELECT m.team_id FROM bot_team_members m WHERE m.bot_id = b.bot_id LIMIT 1) AS team_id,
                        b.engine_id, b.model, b.effort, b.approval_mode, b.workspace_dir,
                        b.extra_folders_json, b.codex_access, b.backups_json, b.v2_customized,
                        b.source, b.updated_at, b.context_tokens, b.picture_asset
                 FROM bot_profiles b WHERE b.bot_id = ?1",
                params![bot_id],
                map_bot_row,
            )
            .optional()?
            .ok_or_else(|| ChatHubError::UnknownBot(bot_id.to_string()))
    }

    /// Permanently deletes a bot profile, clears any team chief reference, and cascades its threads
    /// and messages. Leaves any workspace folders on disk untouched.
    pub fn delete_bot(&self, bot_id: &str) -> Result<bool, ChatHubError> {
        let guard = self.ledger.lock().unwrap();
        let conn = guard.connection();
        let _ = conn.execute(
            "UPDATE bot_teams SET chief_bot_id = NULL WHERE chief_bot_id = ?1",
            params![bot_id],
        );
        let _ = conn.execute("DELETE FROM bot_team_members WHERE bot_id = ?1", params![bot_id]);
        let _ = conn.execute("DELETE FROM chat_turn_queue WHERE bot_id = ?1", params![bot_id]);
        let _ = conn.execute("DELETE FROM thread_checkpoints WHERE bot_id = ?1", params![bot_id]);
        let n = conn.execute("DELETE FROM bot_profiles WHERE bot_id = ?1", params![bot_id])?;
        Ok(n > 0)
    }
}

fn map_bot_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<BotProfile> {
    let extra_raw: String = r.get(13)?;
    let backups_raw: String = r.get(15)?;
    Ok(BotProfile {
        bot_id: r.get(0)?,
        name: r.get(1)?,
        title: r.get(2)?,
        instructions: r.get(3)?,
        default_slot_id: r.get(4)?,
        color: r.get(5)?,
        mark: r.get(6)?,
        team_id: r.get(7)?,
        engine_id: r.get(8)?,
        model: r.get(9)?,
        effort: r.get(10)?,
        approval_mode: r.get(11)?,
        workspace_dir: r.get(12)?,
        extra_folders: serde_json::from_str(&extra_raw).unwrap_or_default(),
        codex_access: r.get::<_, i64>(14)? != 0,
        backups: serde_json::from_str(&backups_raw).unwrap_or_default(),
        v2_customized: r.get::<_, i64>(16)? != 0,
        context_tokens: r.get(19)?,
        picture: r.get::<_, Option<String>>(20)?.and_then(|p| Uuid::parse_str(&p).ok()),
        source: r.get(17)?,
        updated_at: parse_dt(&r.get::<_, String>(18)?),
    })
}

pub(crate) fn normalize_bot_id(name: &str, fallback_id: &str) -> String {
    let slug: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    let trimmed = slug.trim_matches('-').to_string();
    if trimmed.is_empty() {
        fallback_id.to_lowercase()
    } else {
        trimmed
    }
}

pub(crate) fn normalize_bot_color(raw: &str) -> String {
    let t = raw.trim();
    if t.starts_with('#') && (t.len() == 4 || t.len() == 7) {
        return t.to_string();
    }
    match t.to_ascii_lowercase().as_str() {
        "green" | "blue" | "red" | "orange" | "purple" | "cyan" | "pink" | "yellow" | "teal"
        | "coral" | "silver" | "chrome" => t.to_ascii_lowercase(),
        _ => "teal".to_string(),
    }
}

pub(crate) fn normalize_bot_mark(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "cat-head" | "cat-sitting" | "cat-visor" | "robot-head" | "robot-full" | "letter"
        | "dog-head" | "robot-dog-head" | "robot-dog-full" => raw.trim().to_ascii_lowercase(),
        _ => "cat-head".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use sql_ledger::SqlLedger;

    use super::*;

    #[test]
    fn persona_or_permission_update_resets_cached_ai_sessions() {
        let ledger = Arc::new(Mutex::new(SqlLedger::open_in_memory().unwrap()));
        let hub = SqliteChatHub::new(ledger).unwrap();
        let thread = hub.create_thread("moxie", "Work".into()).unwrap().thread_id;

        // Seed a cached stateful session (e.g. Codex / ChatGPT plan / Claude Code).
        hub.save_session(thread, "chatgpt", "sess-1", 10).unwrap();
        assert!(hub.session(thread, "chatgpt").unwrap().is_some());

        // Cosmetic change keeps the warm session intact.
        let mut bot = hub.get_bot("moxie").unwrap();
        bot.color = "purple".into();
        hub.upsert_bot(bot.clone()).unwrap();
        assert!(hub.session(thread, "chatgpt").unwrap().is_some());

        // Updating instructions invalidates the cached session so the next turn in this same
        // chat loads the new persona while preserving history.
        bot.instructions = "You may now write code directly.".into();
        hub.upsert_bot(bot.clone()).unwrap();
        assert!(hub.session(thread, "chatgpt").unwrap().is_none());

        // Re-seed and verify changing permissions/folders also invalidates the session.
        hub.save_session(thread, "chatgpt", "sess-2", 20).unwrap();
        bot.extra_folders.push(FolderAccess {
            path: "/tmp/repo".into(),
            mode: "write".into(),
        });
        hub.upsert_bot(bot).unwrap();
        assert!(hub.session(thread, "chatgpt").unwrap().is_none());
    }
}
