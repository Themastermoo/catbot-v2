//! The bots and their teams.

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
        {
            let guard = self.ledger.lock().unwrap();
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
