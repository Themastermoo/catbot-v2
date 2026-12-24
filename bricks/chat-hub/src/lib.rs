//! Persistent Bot Profiles, Chat Threads, Live Agentic Tool Loop, and V1 Importer (`chat.hub/v1`).
//!
//! Owns the `chat` SQLite block (`bot_profiles`, `chat_threads`, `chat_messages`) and orchestrates
//! multi-step local-model turns with VaultCodex memory search, confined project file reads,
//! project task creation, typed team hand-offs, and fail-closed approval checks.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use agent_team::SqliteAgentTeam;
use approval_gate::SqliteApprovalGate;
use approval_port::{ApprovalPort, ApprovalScope};
use chrono::{DateTime, Utc};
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
    }]
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BotProfile {
    pub bot_id: String,
    pub name: String,
    pub title: String,
    pub instructions: String,
    pub default_slot_id: Option<String>,
    pub color: String,
    pub source: String,
    pub updated_at: DateTime<Utc>,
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
    pub bot_ids: Vec<String>,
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
                "#2dd4bf",
            ),
            (
                "palette",
                "Palette",
                "Art Director & Concept Lead",
                "You are Palette, Moo's graphic design and concept-art specialist. Craft vivid visual direction, lighting, composition, and ComfyUI workflow plans for Catbot Studio V2.",
                "#f472b6",
            ),
            (
                "gamewright",
                "Gamewright",
                "Game Systems & Interactive Builder",
                "You are Gamewright, Moo's game design and interactive prototype specialist. Design crisp playable loops, mechanics, and HTML5/Rust prototypes for the Artifact Stage.",
                "#60a5fa",
            ),
            (
                "moxie",
                "Moxie",
                "Chief of Staff & Coordinator",
                "You are Moxie, Moo's Chief of Staff. Track projects, coordinate bot hand-offs, keep notes crisp, and delegate specialized tasks clearly.",
                "#f59e0b",
            ),
        ];
        for (id, name, title, instr, color) in defaults {
            self.upsert_bot(BotProfile {
                bot_id: id.into(),
                name: name.into(),
                title: title.into(),
                instructions: instr.into(),
                default_slot_id: None,
                color: color.into(),
                source: "v2-default".into(),
                updated_at: Utc::now(),
            })?;
        }
        Ok(())
    }

    pub fn upsert_bot(&self, mut bot: BotProfile) -> Result<BotProfile, ChatHubError> {
        bot.updated_at = Utc::now();
        let guard = self.ledger.lock().unwrap();
        guard.connection().execute(
            "INSERT OR REPLACE INTO bot_profiles
             (bot_id, name, title, instructions, default_slot_id, color, source, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                bot.bot_id,
                bot.name,
                bot.title,
                bot.instructions,
                bot.default_slot_id,
                bot.color,
                bot.source,
                bot.updated_at.to_rfc3339()
            ],
        )?;
        Ok(bot)
    }

    pub fn list_bots(&self) -> Result<Vec<BotProfile>, ChatHubError> {
        let guard = self.ledger.lock().unwrap();
        let mut stmt = guard.connection().prepare(
            "SELECT bot_id, name, title, instructions, default_slot_id, color, source, updated_at
             FROM bot_profiles ORDER BY name COLLATE NOCASE ASC",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(BotProfile {
                bot_id: r.get(0)?,
                name: r.get(1)?,
                title: r.get(2)?,
                instructions: r.get(3)?,
                default_slot_id: r.get(4)?,
                color: r.get(5)?,
                source: r.get(6)?,
                updated_at: parse_dt(&r.get::<_, String>(7)?),
            })
        })?;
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
                "SELECT bot_id, name, title, instructions, default_slot_id, color, source, updated_at
                 FROM bot_profiles WHERE bot_id = ?1",
                params![bot_id],
                |r| {
                    Ok(BotProfile {
                        bot_id: r.get(0)?,
                        name: r.get(1)?,
                        title: r.get(2)?,
                        instructions: r.get(3)?,
                        default_slot_id: r.get(4)?,
                        color: r.get(5)?,
                        source: r.get(6)?,
                        updated_at: parse_dt(&r.get::<_, String>(7)?),
                    })
                },
            )
            .optional()?
            .ok_or_else(|| ChatHubError::UnknownBot(bot_id.to_string()))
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

        let mut stmt = conn.prepare(
            "SELECT b.id, b.name, COALESCE(p.title, ''), COALESCE(b.instructions, ''), COALESCE(b.color, '#2dd4bf')
             FROM bots b
             LEFT JOIN bot_profiles p ON p.bot_id = b.id
             WHERE p.archived_at IS NULL
             ORDER BY b.name COLLATE NOCASE ASC",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
            ))
        })?;

        let mut imported_ids = Vec::new();
        for row in rows {
            let (raw_id, name, title, instructions, color) = row?;
            let slug = normalize_bot_id(&name, &raw_id);
            let clean_color = if color.starts_with('#') && (color.len() == 4 || color.len() == 7) {
                color
            } else {
                "#2dd4bf".into()
            };
            self.upsert_bot(BotProfile {
                bot_id: slug.clone(),
                name,
                title,
                instructions,
                default_slot_id: None,
                color: clean_color,
                source: "v1-import".into(),
                updated_at: Utc::now(),
            })?;
            imported_ids.push(slug);
        }

        Ok(V1ImportSummary {
            source_db: v1_db_path.to_path_buf(),
            bots_imported: imported_ids.len(),
            bot_ids: imported_ids,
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

fn extract_tool_call(text: &str) -> Option<(String, Value)> {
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
                "CREATE TABLE bots (id TEXT, name TEXT, instructions TEXT, color TEXT);
                 CREATE TABLE bot_profiles (bot_id TEXT, title TEXT, archived_at TEXT);
                 INSERT INTO bots VALUES ('b1', 'Kiwi', 'Write haiku poems.', '#34d399');
                 INSERT INTO bot_profiles VALUES ('b1', 'Poet Bot', NULL);
                 INSERT INTO bots VALUES ('b2', 'OldBot', 'Archived', '#999999');
                 INSERT INTO bot_profiles VALUES ('b2', 'Archived', '2026-12-01');",
            )
            .unwrap();
        }
        let summary = hub.import_v1_bots(&v1_path).unwrap();
        assert_eq!(summary.bots_imported, 1);
        assert_eq!(summary.bot_ids, vec!["kiwi"]);
        assert_eq!(hub.get_bot("kiwi").unwrap().source, "v1-import");
    }
}
