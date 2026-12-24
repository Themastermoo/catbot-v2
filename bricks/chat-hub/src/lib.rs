//! Persistent Bot Profiles, Chat Threads, Live Agentic Tool Loop, and V1 Importer (`chat.hub/v1`).
//!
//! Owns the `chat` SQLite block (`bot_profiles`, `chat_threads`, `chat_messages`) and orchestrates
//! multi-step local-model turns with VaultCodex memory search, confined project file reads,
//! project task creation, typed team hand-offs, and fail-closed approval checks.

pub mod v2_runtime;
pub use v2_runtime::{
    FolderAccess, ThreadCheckpoint, TurnStreamEvent, build_tool_specs,
    compact_messages_for_context, resolve_bot_path, run_bot_turn_v2,
};

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use agent_team::SqliteAgentTeam;
use approval_gate::SqliteApprovalGate;
use approval_port::{ApprovalPort, ApprovalScope};
use chrono::{DateTime, Utc};
use engine_hub::FallbackEntry;
use infer_port::{GrammarConstraint, InferencePort, Message, TokenUsage, TurnRequest};
use memory_index::SqliteMemoryIndex;
use project_hub::SqliteProjectHub;
use project_port::ProjectWorkspacePort;
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sql_ledger::{SqlLedger, SqlMigration};
use team_port::{AgentEnvelope, TeamBusPort};
use thiserror::Error;
use uuid::Uuid;
use workspace_tools::WorkspaceTools;

pub const CONTRACT: &str = "chat.hub/v1";
pub const SQL_BLOCK_ID: &str = "chat";

pub fn migrations() -> Vec<SqlMigration> {
    vec![SqlMigration {
        block_id: SQL_BLOCK_ID.into(),
        revision: 1,
        description: "create bot_profiles, chat_threads, and chat_messages tables".into(),
        sql: "CREATE TABLE IF NOT EXISTS bot_profiles (
                  bot_id TEXT PRIMARY KEY,
                  name TEXT NOT NULL,
                  title TEXT NOT NULL DEFAULT '',
                  instructions TEXT NOT NULL DEFAULT '',
                  default_slot_id TEXT,
                  color TEXT NOT NULL DEFAULT '#2dd4bf',
                  source TEXT NOT NULL DEFAULT 'v2',
                  updated_at TEXT NOT NULL
              );
              CREATE TABLE IF NOT EXISTS chat_threads (
                  thread_id TEXT PRIMARY KEY,
                  bot_id TEXT NOT NULL REFERENCES bot_profiles(bot_id) ON DELETE CASCADE,
                  title TEXT NOT NULL,
                  created_at TEXT NOT NULL,
                  updated_at TEXT NOT NULL
              );
              CREATE TABLE IF NOT EXISTS chat_messages (
                  id INTEGER PRIMARY KEY AUTOINCREMENT,
                  thread_id TEXT NOT NULL REFERENCES chat_threads(thread_id) ON DELETE CASCADE,
                  role TEXT NOT NULL,
                  sender TEXT NOT NULL,
                  content TEXT NOT NULL,
                  slot_id TEXT,
                  prompt_tokens INTEGER NOT NULL DEFAULT 0,
                  cached_tokens INTEGER NOT NULL DEFAULT 0,
                  completion_tokens INTEGER NOT NULL DEFAULT 0,
                  tool_trace_json TEXT,
                  created_at TEXT NOT NULL
              );
              CREATE INDEX IF NOT EXISTS idx_chat_messages_thread
                  ON chat_messages(thread_id, id);"
            .into(),
    },
    SqlMigration {
        block_id: SQL_BLOCK_ID.into(),
        revision: 2,
        description: "create chat_v1_import_map for idempotent V1 conversation/message/attachment import"
            .into(),
        sql: "CREATE TABLE IF NOT EXISTS chat_v1_import_map (
                  v1_kind TEXT NOT NULL,
                  v1_id TEXT NOT NULL,
                  v2_id TEXT NOT NULL,
                  imported_at TEXT NOT NULL,
                  PRIMARY KEY (v1_kind, v1_id)
              );"
            .into(),
    },
    SqlMigration {
        block_id: SQL_BLOCK_ID.into(),
        revision: 3,
        description: "add bot mascot mark plus bot_teams and bot_team_members tables".into(),
        sql: "ALTER TABLE bot_profiles ADD COLUMN mark TEXT NOT NULL DEFAULT 'cat-head';
              CREATE TABLE IF NOT EXISTS bot_teams (
                  team_id TEXT PRIMARY KEY,
                  name TEXT NOT NULL,
                  chief_bot_id TEXT,
                  color TEXT NOT NULL DEFAULT 'teal',
                  instructions TEXT NOT NULL DEFAULT '',
                  sort_order INTEGER NOT NULL DEFAULT 0,
                  updated_at TEXT NOT NULL
              );
              CREATE TABLE IF NOT EXISTS bot_team_members (
                  team_id TEXT NOT NULL REFERENCES bot_teams(team_id) ON DELETE CASCADE,
                  bot_id TEXT NOT NULL REFERENCES bot_profiles(bot_id) ON DELETE CASCADE,
                  sort_order INTEGER NOT NULL DEFAULT 0,
                  PRIMARY KEY (team_id, bot_id)
              );"
            .into(),
    },
    SqlMigration {
        block_id: SQL_BLOCK_ID.into(),
        revision: 4,
        description: "add per-bot V1 engine/model/effort/approval/folders/backups/customized fields and thread_checkpoints".into(),
        sql: "ALTER TABLE bot_profiles ADD COLUMN engine_id TEXT NOT NULL DEFAULT 'ollama';
              ALTER TABLE bot_profiles ADD COLUMN model TEXT;
              ALTER TABLE bot_profiles ADD COLUMN effort TEXT;
              ALTER TABLE bot_profiles ADD COLUMN approval_mode TEXT NOT NULL DEFAULT 'default';
              ALTER TABLE bot_profiles ADD COLUMN workspace_dir TEXT;
              ALTER TABLE bot_profiles ADD COLUMN extra_folders_json TEXT NOT NULL DEFAULT '[]';
              ALTER TABLE bot_profiles ADD COLUMN codex_access INTEGER NOT NULL DEFAULT 1;
              ALTER TABLE bot_profiles ADD COLUMN backups_json TEXT NOT NULL DEFAULT '[]';
              ALTER TABLE bot_profiles ADD COLUMN v2_customized INTEGER NOT NULL DEFAULT 0;
              CREATE TABLE IF NOT EXISTS thread_checkpoints (
                  id INTEGER PRIMARY KEY AUTOINCREMENT,
                  thread_id TEXT NOT NULL REFERENCES chat_threads(thread_id) ON DELETE CASCADE,
                  bot_id TEXT NOT NULL,
                  workspace_dir TEXT NOT NULL,
                  before_commit TEXT NOT NULL,
                  after_commit TEXT,
                  created_at TEXT NOT NULL
              );
              CREATE INDEX IF NOT EXISTS idx_thread_checkpoints_thread
                  ON thread_checkpoints(thread_id, id);"
            .into(),
    }]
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
    pub source: String,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BotTeam {
    pub team_id: String,
    pub name: String,
    #[serde(default)]
    pub chief_bot_id: Option<String>,
    #[serde(default = "default_team_color")]
    pub color: String,
    #[serde(default)]
    pub instructions: String,
    #[serde(default)]
    pub sort_order: i64,
    #[serde(default)]
    pub members: Vec<String>,
    pub updated_at: DateTime<Utc>,
}

fn default_team_color() -> String {
    "teal".to_string()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatThread {
    pub thread_id: Uuid,
    pub bot_id: String,
    pub title: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolTraceItem {
    pub tool: String,
    pub args: Value,
    pub ok: bool,
    pub output_preview: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatMessage {
    pub id: i64,
    pub thread_id: Uuid,
    pub role: String,
    pub sender: String,
    pub content: String,
    pub slot_id: Option<String>,
    pub usage: TokenUsage,
    pub tool_trace: Vec<ToolTraceItem>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BotTurnOutcome {
    pub thread_id: Uuid,
    pub bot_id: String,
    pub slot_id: String,
    pub reply: ChatMessage,
    pub tool_trace: Vec<ToolTraceItem>,
    pub pending_approval: Option<PendingToolApproval>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingToolApproval {
    pub bot_id: String,
    pub action_kind: String,
    pub summary: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct V1ImportSummary {
    pub source_db: PathBuf,
    pub bots_imported: usize,
    pub teams_imported: usize,
    pub bot_ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct V1AttachmentInfo {
    pub v1_id: String,
    pub bot_id: String,
    pub name: String,
    pub resolved_path: PathBuf,
    pub mime: String,
    pub size_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct V1HistoryImportSummary {
    pub source_db: PathBuf,
    pub bots_imported: usize,
    pub threads_imported: usize,
    pub threads_skipped_existing: usize,
    pub messages_imported: usize,
    pub messages_skipped_existing: usize,
    pub attachments_found: usize,
    pub attachments_imported: usize,
}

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
    #[error("no local model slot configured — click 'Discover Local Models' or register a slot first")]
    NoModelSlot,
    #[error("inference error: {0}")]
    Infer(#[from] infer_port::InferError),
    #[error("engine error: {0}")]
    Engine(String),
    #[error("v1 database not found at '{0}'")]
    V1NotFound(String),
}

/// Persistent bot/thread store and live agentic tool-calling coordinator.
pub struct SqliteChatHub {
    ledger: Arc<Mutex<SqlLedger>>,
}

impl SqliteChatHub {
    pub fn new(ledger: Arc<Mutex<SqlLedger>>) -> Result<Self, ChatHubError> {
        ledger.lock().unwrap().apply_migrations(&migrations())?;
        let hub = Self { ledger };
        hub.seed_defaults_if_empty()?;
        Ok(hub)
    }

    fn seed_defaults_if_empty(&self) -> Result<(), ChatHubError> {
        let count: i64 = {
            let guard = self.ledger.lock().unwrap();
            guard
                .connection()
                .query_row("SELECT COUNT(*) FROM bot_profiles", [], |r| r.get(0))?
        };
        if count > 0 {
            return Ok(());
        }
        let defaults = [
            (
                "codemonkey",
                "Codemonkey",
                "Systems & Rust Engineer",
                "You are Codemonkey, Moo's modular Rust and software engineering specialist. Give crisp, direct, actionable answers. Use tools when searching VaultCodex or inspecting assigned projects.",
                "orange",
                "robot-full",
            ),
            (
                "palette",
                "Palette",
                "Art Director & Concept Lead",
                "You are Palette, Moo's graphic design and concept-art specialist. Craft vivid visual direction, lighting, composition, and ComfyUI workflow plans for Catbot Studio V2.",
                "pink",
                "robot-full",
            ),
            (
                "gamewright",
                "Gamewright",
                "Game Systems & Interactive Builder",
                "You are Gamewright, Moo's game design and interactive prototype specialist. Design crisp playable loops, mechanics, and HTML5/Rust prototypes for the Artifact Stage.",
                "purple",
                "robot-full",
            ),
            (
                "moxie",
                "Moxie",
                "Chief of Staff & Coordinator",
                "You are Moxie, Moo's Chief of Staff. Track projects, coordinate bot hand-offs, keep notes crisp, and delegate specialized tasks clearly.",
                "teal",
                "robot-head",
            ),
        ];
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
        {
            let guard = self.ledger.lock().unwrap();
            guard.connection().execute(
                "INSERT INTO bot_profiles
                 (bot_id, name, title, instructions, default_slot_id, color, mark,
                  engine_id, model, effort, approval_mode, workspace_dir,
                  extra_folders_json, codex_access, backups_json, v2_customized,
                  source, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18)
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
                   source = excluded.source,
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
                    bot.updated_at.to_rfc3339()
                ],
            )?;
        }
        if let Some(tid) = team_id {
            if tid.trim().is_empty() {
                self.set_bot_team(&bot.bot_id, None)?;
                bot.team_id = None;
            } else {
                self.set_bot_team(&bot.bot_id, Some(tid.trim()))?;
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
                    b.source, b.updated_at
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
                        b.source, b.updated_at
                 FROM bot_profiles b WHERE b.bot_id = ?1",
                params![bot_id],
                map_bot_row,
            )
            .optional()?
            .ok_or_else(|| ChatHubError::UnknownBot(bot_id.to_string()))
    }

    pub fn record_checkpoint(
        &self,
        thread_id: Uuid,
        bot_id: &str,
        workspace_dir: &Path,
        before_commit: &str,
        after_commit: Option<&str>,
    ) -> Result<i64, ChatHubError> {
        let guard = self.ledger.lock().unwrap();
        guard.connection().execute(
            "INSERT INTO thread_checkpoints
             (thread_id, bot_id, workspace_dir, before_commit, after_commit, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                thread_id.to_string(),
                bot_id,
                workspace_dir.display().to_string(),
                before_commit,
                after_commit,
                Utc::now().to_rfc3339()
            ],
        )?;
        Ok(guard.connection().last_insert_rowid())
    }

    pub fn list_checkpoints(&self, thread_id: Uuid) -> Result<Vec<ThreadCheckpoint>, ChatHubError> {
        let guard = self.ledger.lock().unwrap();
        let mut stmt = guard.connection().prepare(
            "SELECT id, thread_id, bot_id, workspace_dir, before_commit, after_commit, created_at
             FROM thread_checkpoints WHERE thread_id = ?1 ORDER BY id DESC LIMIT 20",
        )?;
        let rows = stmt.query_map(params![thread_id.to_string()], |r| {
            Ok(ThreadCheckpoint {
                id: r.get(0)?,
                thread_id: Uuid::parse_str(&r.get::<_, String>(1)?).unwrap_or(thread_id),
                bot_id: r.get(2)?,
                workspace_dir: PathBuf::from(r.get::<_, String>(3)?),
                before_commit: r.get(4)?,
                after_commit: r.get(5)?,
                created_at: r.get(6)?,
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn undo_last_checkpoint(
        &self,
        thread_id: Uuid,
        approval: Arc<dyn ApprovalPort>,
    ) -> Result<ThreadCheckpoint, ChatHubError> {
        let cps = self.list_checkpoints(thread_id)?;
        let latest = cps
            .into_iter()
            .next()
            .ok_or_else(|| ChatHubError::Engine("no checkpoint available to undo".into()))?;
        let ws = WorkspaceTools::new(latest.workspace_dir.clone(), latest.bot_id.clone(), approval)
            .map_err(|e| ChatHubError::Engine(e.to_string()))?;
        ws.restore_checkpoint(&latest.before_commit)
            .map_err(|e| ChatHubError::Engine(e.to_string()))?;
        Ok(latest)
    }

    pub fn list_teams(&self) -> Result<Vec<BotTeam>, ChatHubError> {
        let guard = self.ledger.lock().unwrap();
        let conn = guard.connection();
        let mut stmt = conn.prepare(
            "SELECT team_id, name, chief_bot_id, color, instructions, sort_order, updated_at
             FROM bot_teams
             ORDER BY sort_order ASC, name COLLATE NOCASE ASC",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(BotTeam {
                team_id: r.get(0)?,
                name: r.get(1)?,
                chief_bot_id: r.get(2)?,
                color: r.get(3)?,
                instructions: r.get(4)?,
                sort_order: r.get(5)?,
                members: Vec::new(),
                updated_at: parse_dt(&r.get::<_, String>(6)?),
            })
        })?;
        let mut teams = Vec::new();
        for row in rows {
            let mut team = row?;
            let mut mstmt = conn.prepare(
                "SELECT m.bot_id
                 FROM bot_team_members m
                 JOIN bot_profiles b ON b.bot_id = m.bot_id
                 WHERE m.team_id = ?1
                 ORDER BY m.sort_order ASC, b.name COLLATE NOCASE ASC",
            )?;
            let members: Vec<String> = mstmt
                .query_map(params![team.team_id], |r| r.get::<_, String>(0))?
                .flatten()
                .collect();
            team.members = members;
            teams.push(team);
        }
        Ok(teams)
    }

    pub fn upsert_team(&self, mut team: BotTeam) -> Result<BotTeam, ChatHubError> {
        team.updated_at = Utc::now();
        if team.team_id.trim().is_empty() {
            team.team_id = normalize_bot_id(&team.name, "team");
        }
        if team.color.trim().is_empty() {
            team.color = default_team_color();
        }
        let guard = self.ledger.lock().unwrap();
        guard.connection().execute(
            "INSERT INTO bot_teams (team_id, name, chief_bot_id, color, instructions, sort_order, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(team_id) DO UPDATE SET
               name = excluded.name,
               chief_bot_id = excluded.chief_bot_id,
               color = excluded.color,
               instructions = excluded.instructions,
               sort_order = excluded.sort_order,
               updated_at = excluded.updated_at",
            params![
                team.team_id,
                team.name,
                team.chief_bot_id,
                team.color,
                team.instructions,
                team.sort_order,
                team.updated_at.to_rfc3339()
            ],
        )?;
        Ok(team)
    }

    pub fn set_bot_team(&self, bot_id: &str, team_id: Option<&str>) -> Result<(), ChatHubError> {
        let guard = self.ledger.lock().unwrap();
        let conn = guard.connection();
        conn.execute(
            "DELETE FROM bot_team_members WHERE bot_id = ?1",
            params![bot_id],
        )?;
        if let Some(tid) = team_id
            && !tid.trim().is_empty()
        {
            let exists: bool = conn
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM bot_teams WHERE team_id = ?1)",
                    params![tid],
                    |r| r.get(0),
                )
                .unwrap_or(false);
            if exists {
                conn.execute(
                    "INSERT OR REPLACE INTO bot_team_members (team_id, bot_id, sort_order)
                     VALUES (?1, ?2, 0)",
                    params![tid, bot_id],
                )?;
            }
        }
        Ok(())
    }

    pub fn ensure_default_thread(&self, bot_id: &str) -> Result<ChatThread, ChatHubError> {
        let _ = self.get_bot(bot_id)?;
        let existing = self.list_threads(bot_id)?;
        if let Some(t) = existing.into_iter().next() {
            return Ok(t);
        }
        self.create_thread(bot_id, "Main Thread".into())
    }

    pub fn create_thread(&self, bot_id: &str, title: String) -> Result<ChatThread, ChatHubError> {
        let _ = self.get_bot(bot_id)?;
        let now = Utc::now();
        let thread = ChatThread {
            thread_id: Uuid::new_v4(),
            bot_id: bot_id.to_string(),
            title,
            created_at: now,
            updated_at: now,
        };
        let guard = self.ledger.lock().unwrap();
        guard.connection().execute(
            "INSERT INTO chat_threads (thread_id, bot_id, title, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                thread.thread_id.to_string(),
                thread.bot_id,
                thread.title,
                now.to_rfc3339(),
                now.to_rfc3339()
            ],
        )?;
        Ok(thread)
    }

    pub fn list_threads(&self, bot_id: &str) -> Result<Vec<ChatThread>, ChatHubError> {
        let guard = self.ledger.lock().unwrap();
        let mut stmt = guard.connection().prepare(
            "SELECT thread_id, bot_id, title, created_at, updated_at
             FROM chat_threads WHERE bot_id = ?1 ORDER BY updated_at DESC",
        )?;
        let rows = stmt.query_map(params![bot_id], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (tid, bid, title, c, u) = row?;
            if let Ok(thread_id) = Uuid::parse_str(&tid) {
                out.push(ChatThread {
                    thread_id,
                    bot_id: bid,
                    title,
                    created_at: parse_dt(&c),
                    updated_at: parse_dt(&u),
                });
            }
        }
        Ok(out)
    }

    pub fn list_messages(&self, thread_id: Uuid, limit: usize) -> Result<Vec<ChatMessage>, ChatHubError> {
        let guard = self.ledger.lock().unwrap();
        let mut stmt = guard.connection().prepare(
            "SELECT id, role, sender, content, slot_id, prompt_tokens, cached_tokens, completion_tokens, tool_trace_json, created_at
             FROM chat_messages WHERE thread_id = ?1 ORDER BY id ASC LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![thread_id.to_string(), limit as i64], |r| {
            let trace_s: Option<String> = r.get(8)?;
            let tool_trace = trace_s
                .and_then(|s| serde_json::from_str::<Vec<ToolTraceItem>>(&s).ok())
                .unwrap_or_default();
            Ok(ChatMessage {
                id: r.get(0)?,
                thread_id,
                role: r.get(1)?,
                sender: r.get(2)?,
                content: r.get(3)?,
                slot_id: r.get(4)?,
                usage: TokenUsage {
                    prompt_tokens: r.get::<_, i64>(5)?.max(0) as u32,
                    cached_prompt_tokens: r.get::<_, i64>(6)?.max(0) as u32,
                    completion_tokens: r.get::<_, i64>(7)?.max(0) as u32,
                },
                tool_trace,
                created_at: parse_dt(&r.get::<_, String>(9)?),
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn append_message(
        &self,
        thread_id: Uuid,
        role: &str,
        sender: &str,
        content: &str,
        slot_id: Option<&str>,
        usage: &TokenUsage,
        tool_trace: &[ToolTraceItem],
    ) -> Result<ChatMessage, ChatHubError> {
        let now = Utc::now();
        let trace_json = if tool_trace.is_empty() {
            None
        } else {
            serde_json::to_string(tool_trace).ok()
        };
        let guard = self.ledger.lock().unwrap();
        let conn = guard.connection();
        conn.execute(
            "INSERT INTO chat_messages
             (thread_id, role, sender, content, slot_id, prompt_tokens, cached_tokens, completion_tokens, tool_trace_json, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                thread_id.to_string(),
                role,
                sender,
                content,
                slot_id,
                usage.prompt_tokens as i64,
                usage.cached_prompt_tokens as i64,
                usage.completion_tokens as i64,
                trace_json,
                now.to_rfc3339()
            ],
        )?;
        let id = conn.last_insert_rowid();
        let _ = conn.execute(
            "UPDATE chat_threads SET updated_at = ?1 WHERE thread_id = ?2",
            params![now.to_rfc3339(), thread_id.to_string()],
        );
        Ok(ChatMessage {
            id,
            thread_id,
            role: role.to_string(),
            sender: sender.to_string(),
            content: content.to_string(),
            slot_id: slot_id.map(str::to_string),
            usage: usage.clone(),
            tool_trace: tool_trace.to_vec(),
            created_at: now,
        })
    }

    /// Safely imports bots from Catbot V1's SQLite database in strict read-only mode (never modifies V1).
    pub fn import_v1_bots(&self, v1_db_path: &Path) -> Result<V1ImportSummary, ChatHubError> {
        if !v1_db_path.exists() {
            return Err(ChatHubError::V1NotFound(v1_db_path.display().to_string()));
        }
        let conn = Connection::open_with_flags(
            v1_db_path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;

        let has_mark_col = column_exists(&conn, "bots", "mark");
        let has_engine_col = column_exists(&conn, "bots", "engine");
        let has_model_col = column_exists(&conn, "bots", "model");
        let has_effort_col = column_exists(&conn, "bots", "effort");
        let has_mode_col = column_exists(&conn, "bots", "mode");
        let has_codex_col = column_exists(&conn, "bots", "codex");
        let has_folder_col = column_exists(&conn, "bots", "folder");
        let has_read_folders_col = column_exists(&conn, "bots", "read_folders");

        let query = format!(
            "SELECT b.id, b.name, COALESCE(p.title, ''), COALESCE(b.instructions, ''),
                    COALESCE(b.color, 'teal'), {}, {}, {}, {}, {}, {}, {}, {}
             FROM bots b
             LEFT JOIN bot_profiles p ON p.bot_id = b.id
             WHERE p.archived_at IS NULL
             ORDER BY b.name COLLATE NOCASE ASC",
            if has_mark_col { "COALESCE(b.mark, 'cat-head')" } else { "'cat-head'" },
            if has_engine_col { "COALESCE(b.engine, 'claude')" } else { "'claude'" },
            if has_model_col { "b.model" } else { "NULL" },
            if has_effort_col { "b.effort" } else { "NULL" },
            if has_mode_col { "COALESCE(b.mode, 'default')" } else { "'default'" },
            if has_codex_col { "COALESCE(b.codex, 1)" } else { "1" },
            if has_folder_col { "b.folder" } else { "NULL" },
            if has_read_folders_col { "b.read_folders" } else { "NULL" },
        );
        let mut stmt = conn.prepare(&query)?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, String>(5)?,
                r.get::<_, String>(6)?,
                r.get::<_, Option<String>>(7)?,
                r.get::<_, Option<String>>(8)?,
                r.get::<_, String>(9)?,
                r.get::<_, i64>(10)?,
                r.get::<_, Option<String>>(11)?,
                r.get::<_, Option<String>>(12)?,
            ))
        })?;

        let has_settings = table_exists(&conn, "settings");
        let mut raw_to_slug = std::collections::HashMap::<String, String>::new();
        let mut imported_ids = Vec::new();
        for row in rows {
            let (
                raw_id,
                name,
                title,
                instructions,
                color,
                mark,
                engine_id,
                model,
                effort,
                approval_mode,
                codex_flag,
                workspace_dir,
                read_folders_raw,
            ) = row?;
            let slug = normalize_bot_id(&name, &raw_id);
            raw_to_slug.insert(raw_id.clone(), slug.clone());

            // Never overwrite a bot that Moo already customized in V2!
            if let Ok(existing) = self.get_bot(&slug)
                && existing.v2_customized
            {
                imported_ids.push(slug);
                continue;
            }

            let extra_folders: Vec<FolderAccess> = read_folders_raw
                .as_deref()
                .and_then(|s| serde_json::from_str::<Vec<FolderAccess>>(s).ok())
                .unwrap_or_default();

            let backups: Vec<FallbackEntry> = if has_settings {
                conn.query_row(
                    "SELECT value FROM settings WHERE key = ?1",
                    params![format!("backups:{raw_id}")],
                    |r| r.get::<_, String>(0),
                )
                .optional()
                .ok()
                .flatten()
                .and_then(|s| serde_json::from_str::<Vec<FallbackEntry>>(&s).ok())
                .unwrap_or_default()
            } else {
                Vec::new()
            };

            let clean_color = normalize_bot_color(&color);
            let clean_mark = normalize_bot_mark(&mark);
            let clean_engine = if engine_id.trim().is_empty() {
                "claude".to_string()
            } else {
                engine_id.trim().to_ascii_lowercase()
            };
            self.upsert_bot(BotProfile {
                bot_id: slug.clone(),
                name,
                title,
                instructions,
                default_slot_id: None,
                color: clean_color,
                mark: clean_mark,
                team_id: None,
                engine_id: clean_engine,
                model: model.filter(|m| !m.trim().is_empty()),
                effort: effort.filter(|e| !e.trim().is_empty()),
                approval_mode: if approval_mode.trim().is_empty() {
                    "default".into()
                } else {
                    approval_mode
                },
                workspace_dir: workspace_dir.filter(|w| !w.trim().is_empty()),
                extra_folders,
                codex_access: codex_flag != 0,
                backups,
                v2_customized: false,
                source: "v1-import".into(),
                updated_at: Utc::now(),
            })?;
            imported_ids.push(slug);
        }

        // Import V1 Teams (departments setting JSON + fallback channels) read-only.
        let mut teams_imported = 0usize;
        if table_exists(&conn, "settings")
            && let Ok(Some(raw_dept)) = conn
                .query_row(
                    "SELECT value FROM settings WHERE key = 'departments'",
                    [],
                    |r| r.get::<_, String>(0),
                )
                .optional()
            && let Ok(dept_json) = serde_json::from_str::<Value>(&raw_dept)
        {
            let palette = ["teal", "coral", "blue", "purple", "green", "cyan", "pink", "orange"];
            let mut name_to_tid = std::collections::HashMap::<String, String>::new();
            if let Some(list) = dept_json.get("list").and_then(|v| v.as_array()) {
                for (idx, item) in list.iter().enumerate() {
                    let Some(tname) = item.get("name").and_then(|v| v.as_str()) else {
                        continue;
                    };
                    let tid = normalize_bot_id(tname, &format!("team-{idx}"));
                    let chief_slug = item
                        .get("chief")
                        .and_then(|v| v.as_str())
                        .and_then(|raw| raw_to_slug.get(raw).cloned());
                    let instructions = item
                        .get("instructions")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    let color = palette[idx % palette.len()].to_string();
                    self.upsert_team(BotTeam {
                        team_id: tid.clone(),
                        name: tname.to_string(),
                        chief_bot_id: chief_slug,
                        color,
                        instructions,
                        sort_order: idx as i64,
                        members: Vec::new(),
                        updated_at: Utc::now(),
                    })?;
                    name_to_tid.insert(tname.to_string(), tid);
                    teams_imported += 1;
                }
            }
            if let Some(members) = dept_json.get("members").and_then(|v| v.as_object()) {
                for (raw_bot_id, team_name_val) in members {
                    if let (Some(bot_slug), Some(tname)) =
                        (raw_to_slug.get(raw_bot_id), team_name_val.as_str())
                        && let Some(tid) = name_to_tid.get(tname)
                    {
                        let _ = self.set_bot_team(bot_slug, Some(tid));
                    }
                }
            }
        }

        Ok(V1ImportSummary {
            source_db: v1_db_path.to_path_buf(),
            bots_imported: imported_ids.len(),
            teams_imported,
            bot_ids: imported_ids,
        })
    }

    /// Reads Catbot V1's Chief of Staff setting (`settings['chief']` -> `botId`) strictly
    /// read-only and resolves it to the normalized V2 bot slug.
    pub fn read_v1_chief_slug(v1_db_path: &Path) -> Option<String> {
        if !v1_db_path.is_file() {
            return None;
        }
        let conn = Connection::open_with_flags(
            v1_db_path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .ok()?;
        if !table_exists(&conn, "settings") || !table_exists(&conn, "bots") {
            return None;
        }
        let raw_chief: String = conn
            .query_row(
                "SELECT value FROM settings WHERE key = 'chief'",
                [],
                |r| r.get::<_, String>(0),
            )
            .optional()
            .ok()??;
        let parsed = serde_json::from_str::<Value>(&raw_chief).ok()?;
        let raw_bot_id = parsed
            .get("botId")
            .or_else(|| parsed.get("bot_id"))
            .and_then(|v| v.as_str())?
            .trim();
        if raw_bot_id.is_empty() {
            return None;
        }
        let name: String = conn
            .query_row(
                "SELECT name FROM bots WHERE id = ?1",
                params![raw_bot_id],
                |r| r.get::<_, String>(0),
            )
            .optional()
            .ok()??;
        Some(normalize_bot_id(&name, raw_bot_id))
    }

    /// Idempotently imports non-archived Catbot V1 bots, conversations, messages, and attachment
    /// files strictly in `SQLITE_OPEN_READ_ONLY` mode (never modifies V1's database or files).
    pub fn import_v1_history<F>(
        &self,
        v1_db_path: &Path,
        v1_data_dir: &Path,
        max_messages_per_thread: Option<usize>,
        mut on_attachment: F,
    ) -> Result<V1HistoryImportSummary, ChatHubError>
    where
        F: FnMut(&V1AttachmentInfo, &[u8]) -> Option<String>,
    {
        if !v1_db_path.exists() {
            return Err(ChatHubError::V1NotFound(v1_db_path.display().to_string()));
        }
        let bots_summary = self.import_v1_bots(v1_db_path)?;

        let v1 = Connection::open_with_flags(
            v1_db_path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;

        // Map V1 raw bot IDs to normalized V2 bot slugs.
        let mut raw_to_slug = std::collections::HashMap::<String, String>::new();
        {
            let mut stmt = v1.prepare(
                "SELECT b.id, b.name
                 FROM bots b
                 LEFT JOIN bot_profiles p ON p.bot_id = b.id
                 WHERE p.archived_at IS NULL",
            )?;
            let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
            for r in rows.flatten() {
                raw_to_slug.insert(r.0.clone(), normalize_bot_id(&r.1, &r.0));
            }
        }

        let mut threads_imported = 0usize;
        let mut threads_skipped_existing = 0usize;
        let mut messages_imported = 0usize;
        let mut messages_skipped_existing = 0usize;
        let mut attachments_found = 0usize;
        let mut attachments_imported = 0usize;

        // 1. Import conversations -> chat_threads (tracked in chat_v1_import_map for idempotency).
        let mut conv_map = std::collections::HashMap::<String, (Uuid, String)>::new();
        if table_exists(&v1, "conversations") {
            let mut stmt = v1.prepare(
                "SELECT id, bot_id, COALESCE(title, ''), COALESCE(created_at, ''), COALESCE(updated_at, '')
                 FROM conversations
                 WHERE archived_at IS NULL
                 ORDER BY updated_at DESC",
            )?;
            let convs: Vec<(String, String, String, String, String)> = stmt
                .query_map([], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, String>(4)?,
                    ))
                })?
                .flatten()
                .collect();

            for (v1_conv_id, raw_bot_id, title, created_at, updated_at) in convs {
                let Some(bot_slug) = raw_to_slug.get(&raw_bot_id).cloned() else {
                    continue;
                };
                let existing_v2: Option<String> = {
                    let guard = self.ledger.lock().unwrap();
                    guard
                        .connection()
                        .query_row(
                            "SELECT v2_id FROM chat_v1_import_map WHERE v1_kind = 'conversation' AND v1_id = ?1",
                            params![v1_conv_id],
                            |r| r.get(0),
                        )
                        .optional()?
                };

                if let Some(tid_s) = existing_v2
                    && let Ok(tid) = Uuid::parse_str(&tid_s)
                {
                    threads_skipped_existing += 1;
                    conv_map.insert(v1_conv_id, (tid, bot_slug));
                    continue;
                }

                let tid = Uuid::new_v4();
                let clean_title = if title.trim().is_empty() {
                    format!("V1 Chat ({})", v1_conv_id.chars().take(8).collect::<String>())
                } else {
                    title.trim().to_string()
                };
                let now_s = Utc::now().to_rfc3339();
                let c_ts = if created_at.trim().is_empty() { &now_s } else { &created_at };
                let u_ts = if updated_at.trim().is_empty() { c_ts } else { &updated_at };

                {
                    let guard = self.ledger.lock().unwrap();
                    let conn = guard.connection();
                    conn.execute(
                        "INSERT INTO chat_threads (thread_id, bot_id, title, created_at, updated_at)
                         VALUES (?1, ?2, ?3, ?4, ?5)",
                        params![tid.to_string(), bot_slug, clean_title, c_ts, u_ts],
                    )?;
                    conn.execute(
                        "INSERT INTO chat_v1_import_map (v1_kind, v1_id, v2_id, imported_at)
                         VALUES ('conversation', ?1, ?2, ?3)",
                        params![v1_conv_id, tid.to_string(), now_s],
                    )?;
                }
                threads_imported += 1;
                conv_map.insert(v1_conv_id, (tid, bot_slug));
            }
        }

        // 2. Import messages chronologically for each mapped conversation.
        if table_exists(&v1, "messages") {
            for (v1_conv_id, (v2_tid, bot_slug)) in &conv_map {
                let mut stmt = v1.prepare(
                    "SELECT id, COALESCE(role, 'user'), COALESCE(body, ''), COALESCE(at, '')
                     FROM messages
                     WHERE conversation_id = ?1
                     ORDER BY id ASC",
                )?;
                let mut rows: Vec<(i64, String, String, String)> = stmt
                    .query_map(params![v1_conv_id], |r| {
                        Ok((
                            r.get::<_, i64>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, String>(2)?,
                            r.get::<_, String>(3)?,
                        ))
                    })?
                    .flatten()
                    .collect();

                if let Some(cap) = max_messages_per_thread
                    && rows.len() > cap
                {
                    let start = rows.len() - cap;
                    rows = rows.split_off(start);
                }

                let mut guard = self.ledger.lock().unwrap();
                let tx = guard.connection_mut().transaction()?;
                let now_s = Utc::now().to_rfc3339();
                for (v1_msg_id, raw_role, body, at) in rows {
                    let key = v1_msg_id.to_string();
                    let already: bool = tx
                        .query_row(
                            "SELECT EXISTS(SELECT 1 FROM chat_v1_import_map WHERE v1_kind = 'message' AND v1_id = ?1)",
                            params![key],
                            |r| r.get(0),
                        )
                        .unwrap_or(false);
                    if already {
                        messages_skipped_existing += 1;
                        continue;
                    }
                    let (role, sender) = match raw_role.to_ascii_lowercase().as_str() {
                        "user" | "person" | "human" => ("user", "You".to_string()),
                        "system" => ("system", "System".to_string()),
                        _ => ("assistant", format!("@{bot_slug}")),
                    };
                    let ts = if at.trim().is_empty() { &now_s } else { &at };
                    tx.execute(
                        "INSERT INTO chat_messages
                         (thread_id, role, sender, content, slot_id, prompt_tokens, cached_tokens, completion_tokens, tool_trace_json, created_at)
                         VALUES (?1, ?2, ?3, ?4, 'v1-import', 0, 0, 0, NULL, ?5)",
                        params![v2_tid.to_string(), role, sender, body, ts],
                    )?;
                    let inserted_id = tx.last_insert_rowid();
                    tx.execute(
                        "INSERT INTO chat_v1_import_map (v1_kind, v1_id, v2_id, imported_at)
                         VALUES ('message', ?1, ?2, ?3)",
                        params![key, inserted_id.to_string(), now_s],
                    )?;
                    messages_imported += 1;
                }
                tx.commit()?;
            }
        }

        // 3. Import attachments (read-only copy via callback into V2 Asset Bus).
        if table_exists(&v1, "attachments") {
            let mut stmt = v1.prepare(
                "SELECT id, COALESCE(bot_id, ''), COALESCE(name, 'attachment.bin'), COALESCE(path, ''), COALESCE(mime, 'application/octet-stream'), COALESCE(size, 0)
                 FROM attachments
                 ORDER BY created_at ASC",
            )?;
            let atts: Vec<(String, String, String, String, String, i64)> = stmt
                .query_map([], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, String>(4)?,
                        r.get::<_, i64>(5)?,
                    ))
                })?
                .flatten()
                .collect();

            let now_s = Utc::now().to_rfc3339();
            for (v1_att_id, raw_bot_id, name, rel_or_abs, mime, size) in atts {
                attachments_found += 1;
                let already: bool = {
                    let guard = self.ledger.lock().unwrap();
                    guard
                        .connection()
                        .query_row(
                            "SELECT EXISTS(SELECT 1 FROM chat_v1_import_map WHERE v1_kind = 'attachment' AND v1_id = ?1)",
                            params![v1_att_id],
                            |r| r.get(0),
                        )
                        .unwrap_or(false)
                };
                if already || rel_or_abs.trim().is_empty() {
                    continue;
                }
                let p = PathBuf::from(&rel_or_abs);
                let resolved = if p.is_absolute() {
                    p
                } else {
                    v1_data_dir.join(p)
                };
                // Skip oversized (> 25 MiB) or missing files safely.
                let Ok(meta) = std::fs::metadata(&resolved) else {
                    continue;
                };
                if !meta.is_file() || meta.len() > 25 * 1024 * 1024 {
                    continue;
                }
                let Ok(bytes) = std::fs::read(&resolved) else {
                    continue;
                };
                let bot_slug = raw_to_slug
                    .get(&raw_bot_id)
                    .cloned()
                    .unwrap_or_else(|| "v1-import".into());
                let info = V1AttachmentInfo {
                    v1_id: v1_att_id.clone(),
                    bot_id: bot_slug,
                    name,
                    resolved_path: resolved,
                    mime,
                    size_bytes: size.max(0) as u64,
                };
                if let Some(v2_asset_id) = on_attachment(&info, &bytes) {
                    let guard = self.ledger.lock().unwrap();
                    let _ = guard.connection().execute(
                        "INSERT OR IGNORE INTO chat_v1_import_map (v1_kind, v1_id, v2_id, imported_at)
                         VALUES ('attachment', ?1, ?2, ?3)",
                        params![v1_att_id, v2_asset_id, now_s],
                    );
                    attachments_imported += 1;
                }
            }
        }

        Ok(V1HistoryImportSummary {
            source_db: v1_db_path.to_path_buf(),
            bots_imported: bots_summary.bots_imported,
            threads_imported,
            threads_skipped_existing,
            messages_imported,
            messages_skipped_existing,
            attachments_found,
            attachments_imported,
        })
    }

    /// Executes a live local-model turn with bounded multi-step tool execution (`memory_search`,
    /// `project_list`, `project_read_file`, `project_add_task`, `team_delegate`).
    #[allow(clippy::too_many_arguments)]
    pub async fn run_bot_turn(
        &self,
        bot_id: &str,
        thread_id: Option<Uuid>,
        slot_id_override: Option<String>,
        user_text: &str,
        infer: &Arc<dyn InferencePort>,
        memory: &Arc<SqliteMemoryIndex>,
        projects: &Arc<SqliteProjectHub>,
        team: &Arc<SqliteAgentTeam>,
        approval: &Arc<SqliteApprovalGate>,
    ) -> Result<BotTurnOutcome, ChatHubError> {
        let bot = self.get_bot(bot_id)?;
        let thread = match thread_id {
            Some(tid) => {
                let threads = self.list_threads(bot_id)?;
                threads
                    .into_iter()
                    .find(|t| t.thread_id == tid)
                    .ok_or(ChatHubError::UnknownThread(tid))?
            }
            None => self.ensure_default_thread(bot_id)?,
        };

        // Pick requested slot, bot's default slot, or best available local slot.
        let available_slots = infer.list_slots().await?;
        let slot_id = slot_id_override
            .or_else(|| bot.default_slot_id.clone())
            .filter(|id| available_slots.iter().any(|s| &s.id == id))
            .or_else(|| {
                available_slots
                    .iter()
                    .find(|s| s.model_name.contains("llama3.1") || s.model_name.contains("qwen3"))
                    .or_else(|| available_slots.first())
                    .map(|s| s.id.clone())
            })
            .ok_or(ChatHubError::NoModelSlot)?;

        // Persist the incoming user message first.
        let zero_usage = TokenUsage {
            prompt_tokens: 0,
            cached_prompt_tokens: 0,
            completion_tokens: 0,
        };
        self.append_message(
            thread.thread_id,
            "user",
            "You",
            user_text,
            None,
            &zero_usage,
            &[],
        )?;

        // Build system prompt including owned projects and compact tool syntax.
        let owned_projects: Vec<String> = projects
            .list_projects()
            .unwrap_or_default()
            .into_iter()
            .filter(|p| p.has_bot_access(&bot.bot_id, &[]))
            .map(|p| format!("{} ({} -> {})", p.name, p.project_id, p.root_path.display()))
            .collect();

        let sys_prompt = format!(
            "{}\n\nAssigned native projects: {}.\n\
             Available local tools (ONLY emit a <tool_call> tag if you actually need a tool; otherwise answer directly in plain prose):\n\
             - memory_search: {{\"tool\":\"memory_search\",\"args\":{{\"query\":\"...\"}}}}\n\
             - project_list: {{\"tool\":\"project_list\",\"args\":{{}}}}\n\
             - project_read_file: {{\"tool\":\"project_read_file\",\"args\":{{\"project_id\":\"<uuid>\",\"rel_path\":\"...\"}}}}\n\
             - project_add_task: {{\"tool\":\"project_add_task\",\"args\":{{\"project_id\":\"<uuid>\",\"title\":\"...\"}}}}\n\
             - team_delegate: {{\"tool\":\"team_delegate\",\"args\":{{\"to_bot\":\"...\",\"goal\":\"...\"}}}}\n\
             Format when calling a tool: <tool_call>{{\"tool\":\"...\",\"args\":{{...}}}}</tool_call>",
            if bot.instructions.trim().is_empty() {
                format!("You are {}, a local Catbot V2 assistant.", bot.name)
            } else {
                bot.instructions.clone()
            },
            if owned_projects.is_empty() {
                "none".into()
            } else {
                owned_projects.join(", ")
            }
        );

        let history = self.list_messages(thread.thread_id, 24)?;
        let mut messages = vec![Message {
            role: "system".into(),
            text: sys_prompt,
            image_refs: vec![],
        }];
        for m in history {
            messages.push(Message {
                role: m.role,
                text: m.content,
                image_refs: vec![],
            });
        }

        let mut total_usage = zero_usage;
        let mut tool_trace = Vec::new();
        let mut pending_approval: Option<PendingToolApproval> = None;
        let mut final_text = String::new();
        let turn_id = Uuid::new_v4();

        for _round in 0..3 {
            let resp = infer
                .run_turn(TurnRequest {
                    slot_id: slot_id.clone(),
                    messages: messages.clone(),
                    grammar: GrammarConstraint::None,
                    max_output_tokens: 768,
                    prefix_cache_key: Some(format!("thread:{}", thread.thread_id)),
                })
                .await?;

            total_usage.prompt_tokens = total_usage.prompt_tokens.saturating_add(resp.usage.prompt_tokens);
            total_usage.cached_prompt_tokens =
                total_usage.cached_prompt_tokens.saturating_add(resp.usage.cached_prompt_tokens);
            total_usage.completion_tokens =
                total_usage.completion_tokens.saturating_add(resp.usage.completion_tokens);

            if let Some((tool_name, args)) = extract_tool_call(&resp.text) {
                let (ok, output, approval_need) = execute_local_tool(
                    &bot.bot_id,
                    turn_id,
                    &tool_name,
                    &args,
                    memory,
                    projects,
                    team,
                    approval,
                );
                if let Some(pend) = approval_need {
                    pending_approval = Some(pend);
                }
                tool_trace.push(ToolTraceItem {
                    tool: tool_name.clone(),
                    args,
                    ok,
                    output_preview: output.chars().take(280).collect(),
                });
                messages.push(Message {
                    role: "assistant".into(),
                    text: resp.text,
                    image_refs: vec![],
                });
                messages.push(Message {
                    role: "user".into(),
                    text: format!(
                        "Tool `{tool_name}` result (ok={ok}):\n{output}\n\nNow give your concise answer to the user."
                    ),
                    image_refs: vec![],
                });
                continue;
            }

            final_text = resp.text;
            break;
        }

        if final_text.trim().is_empty() {
            final_text = "Completed tool checks.".into();
        }

        let reply = self.append_message(
            thread.thread_id,
            "assistant",
            &format!("@{}", bot.bot_id),
            &final_text,
            Some(&slot_id),
            &total_usage,
            &tool_trace,
        )?;

        Ok(BotTurnOutcome {
            thread_id: thread.thread_id,
            bot_id: bot.bot_id,
            slot_id,
            reply,
            tool_trace,
            pending_approval,
        })
    }
}

#[allow(clippy::too_many_arguments)]
fn execute_local_tool(
    bot_id: &str,
    turn_id: Uuid,
    tool: &str,
    args: &Value,
    memory: &Arc<SqliteMemoryIndex>,
    projects: &Arc<SqliteProjectHub>,
    team: &Arc<SqliteAgentTeam>,
    approval: &Arc<SqliteApprovalGate>,
) -> (bool, String, Option<PendingToolApproval>) {
    match tool {
        "memory_search" => {
            let query = args["query"].as_str().unwrap_or("");
            match memory.query_for_bot(bot_id, &[], query, 5) {
                Ok(hits) if hits.is_empty() => (true, "No matching notes found.".into(), None),
                Ok(hits) => {
                    let text = hits
                        .into_iter()
                        .map(|h| format!("- [{}] {}: {}", h.bank_id, h.rel_path, h.snippet))
                        .collect::<Vec<_>>()
                        .join("\n");
                    (true, text, None)
                }
                Err(e) => (false, format!("memory_search failed: {e}"), None),
            }
        }
        "project_list" => {
            let list = projects.list_projects().unwrap_or_default();
            let lines: Vec<String> = list
                .into_iter()
                .map(|p| {
                    format!(
                        "- {} (id={}, open={}, root={})",
                        p.name,
                        p.project_id,
                        p.is_open,
                        p.root_path.display()
                    )
                })
                .collect();
            (
                true,
                if lines.is_empty() {
                    "No projects saved yet.".into()
                } else {
                    lines.join("\n")
                },
                None,
            )
        }
        "project_read_file" => {
            let pid = args["project_id"]
                .as_str()
                .and_then(|s| Uuid::parse_str(s).ok());
            let rel = args["rel_path"].as_str().unwrap_or("");
            let Some(pid) = pid else {
                return (false, "invalid or missing project_id UUID".into(), None);
            };
            let proj = projects
                .list_projects()
                .unwrap_or_default()
                .into_iter()
                .find(|p| p.project_id == pid);
            let Some(proj) = proj else {
                return (false, format!("project {pid} not found"), None);
            };
            if !proj.has_bot_access(bot_id, &[]) {
                return (
                    false,
                    format!("bot @{bot_id} is not assigned as an owner of project '{}'", proj.name),
                    None,
                );
            }
            let approval_port: Arc<dyn ApprovalPort> = approval.clone();
            let Ok(ws) = WorkspaceTools::new(proj.root_path.clone(), bot_id.into(), approval_port)
            else {
                return (false, "could not open project workspace".into(), None);
            };
            match ws.read_file(
                Path::new(rel),
                ApprovalScope::ForThisRequest { turn_id },
                true,
            ) {
                Ok(content) => (true, content.chars().take(1800).collect(), None),
                Err(workspace_tools::WorkspaceError::Denied(reason)) => (
                    false,
                    format!("Approval required to read `{rel}` ({reason})."),
                    Some(PendingToolApproval {
                        bot_id: bot_id.into(),
                        action_kind: "fs.read".into(),
                        summary: format!("Allow @{bot_id} to read files in project '{}'", proj.name),
                    }),
                ),
                Err(e) => (false, format!("read failed: {e}"), None),
            }
        }
        "project_add_task" => {
            let pid = args["project_id"]
                .as_str()
                .and_then(|s| Uuid::parse_str(s).ok());
            let title = args["title"].as_str().unwrap_or("").trim();
            let Some(pid) = pid else {
                return (false, "invalid or missing project_id UUID".into(), None);
            };
            if title.is_empty() {
                return (false, "task title is required".into(), None);
            }
            match projects.create_task(pid, title.to_string(), Some(bot_id.into())) {
                Ok(t) => (true, format!("Created task '{}' ({})", t.title, t.task_id), None),
                Err(e) => (false, format!("create_task failed: {e}"), None),
            }
        }
        "team_delegate" => {
            let to_bot = args["to_bot"].as_str().unwrap_or("palette");
            let goal = args["goal"].as_str().unwrap_or("assist");
            let env = AgentEnvelope::Delegate {
                task_id: Uuid::new_v4(),
                from_bot: bot_id.into(),
                to_bot: to_bot.into(),
                goal: goal.into(),
                context_slice: json!({ "source": "chat-hub" }),
                max_steps: Some(4),
            };
            match team.dispatch(env) {
                Ok(()) => (
                    true,
                    format!("Dispatched typed Delegate envelope to @{to_bot}: {goal}"),
                    None,
                ),
                Err(e) => (false, format!("team_delegate failed: {e}"), None),
            }
        }
        other => (false, format!("unknown tool '{other}'"), None),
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
        source: r.get(17)?,
        updated_at: parse_dt(&r.get::<_, String>(18)?),
    })
}

pub(crate) fn extract_tool_call(text: &str) -> Option<(String, Value)> {
    let start = text.find("<tool_call>")?;
    let after = &text[start + "<tool_call>".len()..];
    let end = after.find("</tool_call>")?;
    let json_str = after[..end].trim();
    let v: Value = serde_json::from_str(json_str).ok()?;
    let tool = v["tool"].as_str()?.to_string();
    let args = v.get("args").cloned().unwrap_or_else(|| json!({}));
    Some((tool, args))
}

fn normalize_bot_id(name: &str, fallback_id: &str) -> String {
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

fn normalize_bot_color(raw: &str) -> String {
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

fn normalize_bot_mark(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "cat-head" | "cat-sitting" | "cat-visor" | "robot-head" | "robot-full" | "letter"
        | "dog-head" | "robot-dog-head" | "robot-dog-full" => raw.trim().to_ascii_lowercase(),
        _ => "cat-head".to_string(),
    }
}

fn column_exists(conn: &Connection, table: &str, col: &str) -> bool {
    let Ok(mut stmt) = conn.prepare(&format!("PRAGMA table_info({table})")) else {
        return false;
    };
    let Ok(rows) = stmt.query_map([], |r| r.get::<_, String>(1)) else {
        return false;
    };
    rows.flatten().any(|c| c.eq_ignore_ascii_case(col))
}

fn table_exists(conn: &Connection, name: &str) -> bool {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1)",
        params![name],
        |r| r.get::<_, i64>(0),
    )
    .map(|v| v != 0)
    .unwrap_or(false)
}

fn parse_dt(s: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(s)
        .map(|d| d.with_timezone(&Utc))
        .unwrap_or_else(|_| Utc::now())
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use infer_port::{InferError, ModelSlot, ModelTier, TurnResponse};
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct ToolCallingMockInfer {
        calls: AtomicUsize,
    }

    #[async_trait]
    impl InferencePort for ToolCallingMockInfer {
        async fn list_slots(&self) -> Result<Vec<ModelSlot>, InferError> {
            Ok(vec![ModelSlot {
                id: "ollama:llama3.1-8b".into(),
                model_name: "llama3.1:8b".into(),
                tier: ModelTier::LocalUtility,
                context_tokens: 16384,
                vram_mb: 5000,
                supports_vision: false,
                supports_grammar: true,
            }])
        }

        async fn run_turn(&self, _req: TurnRequest) -> Result<TurnResponse, InferError> {
            let n = self.calls.fetch_add(1, Ordering::SeqCst);
            if n == 0 {
                Ok(TurnResponse {
                    text: r#"<tool_call>{"tool":"project_list","args":{}}</tool_call>"#.into(),
                    usage: TokenUsage {
                        prompt_tokens: 80,
                        cached_prompt_tokens: 0,
                        completion_tokens: 18,
                    },
                    finish_reason: "stop".into(),
                })
            } else {
                Ok(TurnResponse {
                    text: "Checked your projects and everything is ready!".into(),
                    usage: TokenUsage {
                        prompt_tokens: 120,
                        cached_prompt_tokens: 80,
                        completion_tokens: 10,
                    },
                    finish_reason: "stop".into(),
                })
            }
        }
    }

    #[tokio::test]
    async fn persists_threads_runs_tool_loop_and_imports_v1_bots_read_only() {
        let ledger = Arc::new(Mutex::new(SqlLedger::open_in_memory().unwrap()));
        let approval = Arc::new(SqliteApprovalGate::new(Arc::clone(&ledger)).unwrap());
        let memory = Arc::new(SqliteMemoryIndex::new(Arc::clone(&ledger)).unwrap());
        let projects = Arc::new(SqliteProjectHub::new(Arc::clone(&ledger)).unwrap());
        let team = Arc::new(SqliteAgentTeam::new(Arc::clone(&ledger), 2).unwrap());
        let hub = SqliteChatHub::new(Arc::clone(&ledger)).unwrap();

        let infer: Arc<dyn InferencePort> = Arc::new(ToolCallingMockInfer {
            calls: AtomicUsize::new(0),
        });

        let out = hub
            .run_bot_turn(
                "codemonkey",
                None,
                None,
                "What projects exist?",
                &infer,
                &memory,
                &projects,
                &team,
                &approval,
            )
            .await
            .unwrap();

        assert_eq!(out.tool_trace.len(), 1);
        assert_eq!(out.tool_trace[0].tool, "project_list");
        assert!(out.tool_trace[0].ok);
        assert!(out.reply.content.contains("ready"));
        assert_eq!(hub.list_messages(out.thread_id, 10).unwrap().len(), 2);

        // Verify read-only V1 DB importer.
        let tmp = tempfile::tempdir().unwrap();
        let v1_path = tmp.path().join("v1.db");
        {
            let c = Connection::open(&v1_path).unwrap();
            c.execute_batch(
                "CREATE TABLE bots (id TEXT, name TEXT, instructions TEXT, color TEXT, mark TEXT);
                 CREATE TABLE bot_profiles (bot_id TEXT, title TEXT, archived_at TEXT);
                 CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT);
                 INSERT INTO bots VALUES ('b1', 'Kiwi', 'Write haiku poems.', 'coral', 'robot-head');
                 INSERT INTO bot_profiles VALUES ('b1', 'Poet Bot', NULL);
                 INSERT INTO bots VALUES ('b2', 'OldBot', 'Archived', '#999999', 'cat-head');
                 INSERT INTO bot_profiles VALUES ('b2', 'Archived', '2026-12-01');
                 INSERT INTO settings VALUES ('departments', '{\"list\":[{\"name\":\"Poetry Guild\",\"chief\":\"b1\",\"instructions\":\"\"}],\"members\":{\"b1\":\"Poetry Guild\"}}');",
            )
            .unwrap();
        }
        let summary = hub.import_v1_bots(&v1_path).unwrap();
        assert_eq!(summary.bots_imported, 1);
        assert_eq!(summary.teams_imported, 1);
        assert_eq!(summary.bot_ids, vec!["kiwi"]);
        let kiwi = hub.get_bot("kiwi").unwrap();
        assert_eq!(kiwi.source, "v1-import");
        assert_eq!(kiwi.color, "coral");
        assert_eq!(kiwi.mark, "robot-head");
        assert_eq!(kiwi.team_id.as_deref(), Some("poetry-guild"));
        assert_eq!(hub.list_teams().unwrap().len(), 1);

        // Verify idempotent V1 chat history & attachment import.
        let att_file = tmp.path().join("attachments/note.txt");
        std::fs::create_dir_all(att_file.parent().unwrap()).unwrap();
        std::fs::write(&att_file, b"hello v1 attachment").unwrap();
        {
            let c = Connection::open(&v1_path).unwrap();
            c.execute_batch(
                "CREATE TABLE conversations (id TEXT, bot_id TEXT, title TEXT, created_at TEXT, updated_at TEXT, archived_at TEXT);
                 CREATE TABLE messages (id INTEGER, conversation_id TEXT, role TEXT, body TEXT, detail TEXT, at TEXT);
                 CREATE TABLE attachments (id TEXT, bot_id TEXT, name TEXT, path TEXT, mime TEXT, size INTEGER, created_at TEXT);
                 INSERT INTO conversations VALUES ('c1', 'b1', 'Haiku Session', '2026-12-20T00:00:00Z', '2026-12-20T00:05:00Z', NULL);
                 INSERT INTO messages VALUES (1, 'c1', 'person', 'Write a poem', '', '2026-12-20T00:00:01Z');
                 INSERT INTO messages VALUES (2, 'c1', 'bot', 'Silent rust compiles', '', '2026-12-20T00:00:02Z');
                 INSERT INTO attachments VALUES ('a1', 'b1', 'note.txt', 'attachments/note.txt', 'text/plain', 19, '2026-12-20T00:01:00Z');",
            )
            .unwrap();
        }
        let h1 = hub
            .import_v1_history(&v1_path, tmp.path(), None, |_info, bytes| {
                assert_eq!(bytes, b"hello v1 attachment");
                Some(Uuid::new_v4().to_string())
            })
            .unwrap();
        assert_eq!(h1.threads_imported, 1);
        assert_eq!(h1.messages_imported, 2);
        assert_eq!(h1.attachments_imported, 1);

        // Running a second time must import 0 duplicates!
        let h2 = hub
            .import_v1_history(&v1_path, tmp.path(), None, |_info, _bytes| {
                panic!("duplicate attachment should be skipped");
            })
            .unwrap();
        assert_eq!(h2.threads_imported, 0);
        assert_eq!(h2.threads_skipped_existing, 1);
        assert_eq!(h2.messages_imported, 0);
        assert_eq!(h2.messages_skipped_existing, 2);
        assert_eq!(h2.attachments_imported, 0);
    }

    #[test]
    fn v1_import_keeps_bot_engine_backups_and_respects_v2_customizations_and_readonly_folders() {
        let ledger = Arc::new(Mutex::new(SqlLedger::open_in_memory().unwrap()));
        let hub = SqliteChatHub::new(Arc::clone(&ledger)).unwrap();

        let tmp = tempfile::tempdir().unwrap();
        let ro_dir = tmp.path().join("readonly_docs");
        let rw_dir = tmp.path().join("bot_ws");
        std::fs::create_dir_all(&ro_dir).unwrap();
        std::fs::create_dir_all(&rw_dir).unwrap();
        std::fs::write(ro_dir.join("note.txt"), "secret read only").unwrap();

        let v1_path = tmp.path().join("v1_full.db");
        {
            let c = Connection::open(&v1_path).unwrap();
            let extra = serde_json::to_string(&vec![FolderAccess {
                path: ro_dir.clone(),
                mode: "read".into(),
            }])
            .unwrap();
            c.execute_batch(
                "CREATE TABLE bots (id TEXT, name TEXT, instructions TEXT, color TEXT, mark TEXT, engine TEXT, model TEXT, effort TEXT, mode TEXT, codex INTEGER, folder TEXT, read_folders TEXT);
                 CREATE TABLE bot_profiles (bot_id TEXT, title TEXT, archived_at TEXT);
                 CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT);",
            )
            .unwrap();
            c.execute(
                "INSERT INTO bots VALUES ('u1', 'Consultant', 'Advise clearly', 'silver', 'cat-head', 'antigravity', 'gemini-4-neon', 'xhigh', 'bypassPermissions', 1, ?1, ?2)",
                params![rw_dir.display().to_string(), extra],
            )
            .unwrap();
            c.execute("INSERT INTO bot_profiles VALUES ('u1', 'Software Consultant', NULL)", [])
                .unwrap();
            c.execute(
                "INSERT INTO settings VALUES ('backups:u1', '[{\"engine\":\"claude\",\"model\":\"opus\"}]')",
                [],
            )
            .unwrap();
        }

        let summary = hub.import_v1_bots(&v1_path).unwrap();
        assert_eq!(summary.bots_imported, 1);
        let mut bot = hub.get_bot("consultant").unwrap();
        assert_eq!(bot.engine_id, "antigravity");
        assert_eq!(bot.model.as_deref(), Some("gemini-4-neon"));
        assert_eq!(bot.effort.as_deref(), Some("xhigh"));
        assert_eq!(bot.approval_mode, "bypassPermissions");
        assert_eq!(bot.backups.len(), 1);
        assert_eq!(bot.backups[0].engine, "claude");

        // Read-only folder allows read, refuses write even under bypassPermissions!
        assert!(resolve_bot_path(&bot, &rw_dir, &[], &ro_dir.join("note.txt").display().to_string(), false).is_ok());
        assert!(resolve_bot_path(&bot, &rw_dir, &[], &ro_dir.join("note.txt").display().to_string(), true).is_err());

        // Customize in V2, then re-import from V1: V2 choice must NOT be overwritten!
        bot.engine_id = "openai".into();
        bot.model = Some("gpt-5".into());
        bot.v2_customized = true;
        hub.upsert_bot(bot).unwrap();

        let _ = hub.import_v1_bots(&v1_path).unwrap();
        let after = hub.get_bot("consultant").unwrap();
        assert_eq!(after.engine_id, "openai");
        assert_eq!(after.model.as_deref(), Some("gpt-5"));
    }
}
