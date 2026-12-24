//! Team chat channels, Burst Mode fan-out, event triggers, and scheduled jobs
//! (`automation.hub/v1`, `team.channels/v1`).
//!
//! Owns the `automation` SQLite WAL block managed by [`sql_ledger::SqlLedger`]:
//! - **Team Chat Channels** (`team_channels`, `channel_members`, `channel_messages`): multi-bot
//!   channels with deterministic, bounded, anti-loop Burst Mode fan-out via
//!   [`AutomationHub::plan_burst_dispatch`].
//! - **Triggers** (`automation_triggers`): event-driven rules with exact or `prefix.*` topic
//!   matching, optional substring filters, prompt templates, enabled toggles, and per-trigger
//!   cooldowns persisted transactionally to prevent trigger storms.
//! - **Scheduled Jobs** (`scheduled_jobs`): one-shot or recurring interval prompts claimed
//!   atomically via [`AutomationHub::claim_due_jobs`].

use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use chrono::{DateTime, Duration, SecondsFormat, Utc};
use rusqlite::{OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use sql_ledger::{LedgerError, SqlLedger, SqlMigration};
use team_port::{AgentEnvelope, TeamPortError};
use thiserror::Error;
use uuid::Uuid;

pub const HUB_CONTRACT: &str = "automation.hub/v1";
pub const CHANNELS_CONTRACT: &str = "team.channels/v1";
pub const SQL_BLOCK_ID: &str = "automation";

pub const DEFAULT_BURST_CONCURRENCY: usize = 4;
pub const DEFAULT_MAX_BURST_DEPTH: u32 = 1;

/// Returns the SQLite migrations owned by the `automation` block.
pub fn migrations() -> Vec<SqlMigration> {
    vec![SqlMigration {
        block_id: SQL_BLOCK_ID.into(),
        revision: 1,
        description: "create team channels, members, messages, triggers, and scheduled jobs tables"
            .into(),
        sql: "CREATE TABLE IF NOT EXISTS team_channels (
                  id TEXT PRIMARY KEY,
                  name TEXT NOT NULL UNIQUE,
                  topic TEXT NOT NULL DEFAULT '',
                  burst_mode INTEGER NOT NULL DEFAULT 0,
                  max_concurrency INTEGER NOT NULL DEFAULT 4,
                  max_burst_depth INTEGER NOT NULL DEFAULT 1,
                  created_at TEXT NOT NULL
              );
              CREATE TABLE IF NOT EXISTS channel_members (
                  channel_id TEXT NOT NULL REFERENCES team_channels(id) ON DELETE CASCADE,
                  bot_id TEXT NOT NULL,
                  role TEXT NOT NULL DEFAULT 'member',
                  joined_at TEXT NOT NULL,
                  PRIMARY KEY (channel_id, bot_id)
              );
              CREATE TABLE IF NOT EXISTS channel_messages (
                  id TEXT PRIMARY KEY,
                  channel_id TEXT NOT NULL REFERENCES team_channels(id) ON DELETE CASCADE,
                  sender_id TEXT NOT NULL,
                  sender_is_bot INTEGER NOT NULL DEFAULT 0,
                  body TEXT NOT NULL,
                  reply_to_id TEXT,
                  burst_root_id TEXT,
                  burst_depth INTEGER NOT NULL DEFAULT 0,
                  created_at TEXT NOT NULL
              );
              CREATE INDEX IF NOT EXISTS idx_channel_messages_channel_created
                  ON channel_messages(channel_id, created_at ASC);
              CREATE INDEX IF NOT EXISTS idx_channel_messages_burst_root
                  ON channel_messages(burst_root_id);
              CREATE TABLE IF NOT EXISTS automation_triggers (
                  id TEXT PRIMARY KEY,
                  name TEXT NOT NULL,
                  on_event_topic TEXT NOT NULL,
                  payload_contains TEXT,
                  bot_id TEXT NOT NULL,
                  prompt_template TEXT NOT NULL,
                  enabled INTEGER NOT NULL DEFAULT 1,
                  cooldown_seconds INTEGER NOT NULL DEFAULT 0,
                  last_fired_at TEXT,
                  fire_count INTEGER NOT NULL DEFAULT 0,
                  created_at TEXT NOT NULL
              );
              CREATE INDEX IF NOT EXISTS idx_automation_triggers_topic_enabled
                  ON automation_triggers(on_event_topic, enabled);
              CREATE TABLE IF NOT EXISTS scheduled_jobs (
                  id TEXT PRIMARY KEY,
                  name TEXT NOT NULL,
                  bot_id TEXT NOT NULL,
                  prompt TEXT NOT NULL,
                  next_run_at TEXT NOT NULL,
                  interval_seconds INTEGER,
                  enabled INTEGER NOT NULL DEFAULT 1,
                  last_run_at TEXT,
                  run_count INTEGER NOT NULL DEFAULT 0,
                  created_at TEXT NOT NULL
              );
              CREATE INDEX IF NOT EXISTS idx_scheduled_jobs_due
                  ON scheduled_jobs(enabled, next_run_at ASC);"
            .into(),
    }]
}

#[derive(Debug, Error)]
pub enum AutomationError {
    #[error("ledger error: {0}")]
    Ledger(#[from] LedgerError),
    #[error("sqlite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("invalid input: {0}")]
    InvalidInput(String),
    #[error("channel '{0}' not found")]
    ChannelNotFound(String),
    #[error("channel name '{0}' already exists")]
    DuplicateChannel(String),
    #[error("message '{0}' not found in channel '{1}'")]
    MessageNotFound(Uuid, String),
    #[error("trigger '{0}' not found")]
    TriggerNotFound(Uuid),
    #[error("scheduled job '{0}' not found")]
    JobNotFound(Uuid),
    #[error("corrupt timestamp '{0}' in database")]
    CorruptTimestamp(String),
}

// ---------------------------------------------------------------------------
// Team Chat Channels & Burst Mode types
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TeamChannel {
    pub id: String,
    pub name: String,
    pub topic: String,
    pub burst_mode: bool,
    pub max_concurrency: usize,
    pub max_burst_depth: u32,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateChannel {
    pub id: Option<String>,
    pub name: String,
    pub topic: String,
    pub burst_mode: bool,
    pub max_concurrency: Option<usize>,
    pub max_burst_depth: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChannelMember {
    pub channel_id: String,
    pub bot_id: String,
    pub role: String,
    pub joined_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChannelMessage {
    pub id: Uuid,
    pub channel_id: String,
    pub sender_id: String,
    pub sender_is_bot: bool,
    pub body: String,
    pub reply_to_id: Option<Uuid>,
    pub burst_root_id: Option<Uuid>,
    pub burst_depth: u32,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PostMessage {
    pub channel_id: String,
    pub sender_id: String,
    pub sender_is_bot: bool,
    pub body: String,
    pub reply_to_id: Option<Uuid>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BurstSkipReason {
    BurstModeDisabled,
    DepthLimitReached,
    ConcurrencyCapZero,
    NoEligibleTargets,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BurstTarget {
    pub dispatch_id: Uuid,
    pub channel_id: String,
    pub bot_id: String,
    pub source_message_id: Uuid,
    pub burst_root_id: Uuid,
    pub next_burst_depth: u32,
    pub prompt: String,
}

impl BurstTarget {
    /// Converts this fan-out target into a typed `team.envelope/v1` delegation envelope.
    pub fn to_delegate_envelope(&self, from_bot: &str) -> Result<AgentEnvelope, TeamPortError> {
        let env = AgentEnvelope::Delegate {
            task_id: self.dispatch_id,
            from_bot: from_bot.to_string(),
            to_bot: self.bot_id.clone(),
            goal: self.prompt.clone(),
            context_slice: serde_json::json!({
                "channel_id": self.channel_id,
                "source_message_id": self.source_message_id,
                "burst_root_id": self.burst_root_id,
                "burst_depth": self.next_burst_depth,
            }),
            max_steps: None,
        };
        env.validate()?;
        Ok(env)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BurstDispatchPlan {
    pub channel_id: String,
    pub source_message_id: Uuid,
    pub burst_root_id: Uuid,
    pub next_burst_depth: u32,
    pub concurrency_cap: usize,
    pub targets: Vec<BurstTarget>,
    /// Eligible member bots beyond `concurrency_cap` that were held back.
    pub deferred_bot_ids: Vec<String>,
    /// Bots skipped because they sent the message or already participated in this burst.
    pub excluded_bot_ids: Vec<String>,
    pub skipped_reason: Option<BurstSkipReason>,
}

// ---------------------------------------------------------------------------
// Triggers types
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutomationTrigger {
    pub id: Uuid,
    pub name: String,
    pub on_event_topic: String,
    pub payload_contains: Option<String>,
    pub bot_id: String,
    pub prompt_template: String,
    pub enabled: bool,
    pub cooldown_seconds: i64,
    pub last_fired_at: Option<DateTime<Utc>>,
    pub fire_count: u64,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateTrigger {
    pub name: String,
    pub on_event_topic: String,
    pub payload_contains: Option<String>,
    pub bot_id: String,
    pub prompt_template: String,
    pub enabled: bool,
    pub cooldown_seconds: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TriggeredJob {
    pub trigger_id: Uuid,
    pub trigger_name: String,
    pub bot_id: String,
    pub topic: String,
    pub prompt: String,
    pub fired_at: DateTime<Utc>,
}

// ---------------------------------------------------------------------------
// Scheduled Jobs types
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScheduledJob {
    pub id: Uuid,
    pub name: String,
    pub bot_id: String,
    pub prompt: String,
    pub next_run_at: DateTime<Utc>,
    /// `None` for one-shot jobs; positive seconds for recurring interval jobs.
    pub interval_seconds: Option<i64>,
    pub enabled: bool,
    pub last_run_at: Option<DateTime<Utc>>,
    pub run_count: u64,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateScheduledJob {
    pub name: String,
    pub bot_id: String,
    pub prompt: String,
    pub next_run_at: DateTime<Utc>,
    pub interval_seconds: Option<i64>,
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClaimedJob {
    pub job_id: Uuid,
    pub name: String,
    pub bot_id: String,
    pub prompt: String,
    pub scheduled_for: DateTime<Utc>,
    pub claimed_at: DateTime<Utc>,
    /// Updated next run time for recurring jobs, or `None` for disabled one-shots.
    pub next_run_at: Option<DateTime<Utc>>,
    pub is_one_shot: bool,
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// Fixed-width UTC RFC 3339 format so SQLite lexicographic ordering matches time ordering losslessly.
fn format_ts(dt: DateTime<Utc>) -> String {
    dt.to_rfc3339_opts(SecondsFormat::Nanos, true)
}

fn parse_ts(s: &str) -> Result<DateTime<Utc>, AutomationError> {
    DateTime::parse_from_rfc3339(s)
        .map(|dt| dt.with_timezone(&Utc))
        .map_err(|_| AutomationError::CorruptTimestamp(s.to_string()))
}

fn require_non_empty<'a>(field: &str, value: &'a str) -> Result<&'a str, AutomationError> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err(AutomationError::InvalidInput(format!(
            "{field} cannot be empty"
        )));
    }
    Ok(trimmed)
}

fn topic_matches(pattern: &str, topic: &str) -> bool {
    if pattern == "*" || pattern == topic {
        return true;
    }
    if let Some(prefix) = pattern.strip_suffix(".*") {
        return topic
            .strip_prefix(prefix)
            .is_some_and(|rest| rest.starts_with('.') && rest.len() > 1);
    }
    false
}

fn render_prompt(template: &str, topic: &str, payload: &str) -> String {
    template
        .replace("{topic}", topic)
        .replace("{payload}", payload)
}

fn advance_next_run(scheduled_for: DateTime<Utc>, interval_secs: i64, now: DateTime<Utc>) -> DateTime<Utc> {
    let interval = interval_secs.max(1);
    let step = Duration::seconds(interval);
    let candidate = scheduled_for + step;
    if candidate > now {
        return candidate;
    }
    // Skip missed intervals to avoid catch-up firing storms while keeping phase alignment.
    let overdue_secs = (now - scheduled_for).num_seconds().max(0);
    let intervals_to_advance = overdue_secs / interval + 1;
    scheduled_for + Duration::seconds(intervals_to_advance * interval)
}

// ---------------------------------------------------------------------------
// AutomationHub
// ---------------------------------------------------------------------------

/// Persistent automation hub backed by the shared WAL SQLite [`SqlLedger`].
pub struct AutomationHub {
    ledger: Arc<Mutex<SqlLedger>>,
}

impl AutomationHub {
    /// Applies the `automation` block migrations and returns a ready [`AutomationHub`].
    pub fn new(ledger: Arc<Mutex<SqlLedger>>) -> Result<Self, AutomationError> {
        ledger.lock().unwrap().apply_migrations(&migrations())?;
        Ok(Self { ledger })
    }

    // -- Team Chat Channels -------------------------------------------------

    pub fn create_channel(&self, req: CreateChannel) -> Result<TeamChannel, AutomationError> {
        let name = require_non_empty("channel name", &req.name)?.to_string();
        let id = match req.id {
            Some(raw) => require_non_empty("channel id", &raw)?.to_string(),
            None => Uuid::new_v4().to_string(),
        };
        let max_concurrency = req.max_concurrency.unwrap_or(DEFAULT_BURST_CONCURRENCY).max(1);
        let max_burst_depth = req.max_burst_depth.unwrap_or(DEFAULT_MAX_BURST_DEPTH);
        let now = Utc::now();
        let now_s = format_ts(now);

        let guard = self.ledger.lock().unwrap();
        let res = guard.connection().execute(
            "INSERT INTO team_channels (id, name, topic, burst_mode, max_concurrency, max_burst_depth, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                id,
                name,
                req.topic,
                i32::from(req.burst_mode),
                max_concurrency as i64,
                max_burst_depth,
                now_s
            ],
        );
        match res {
            Ok(_) => Ok(TeamChannel {
                id,
                name,
                topic: req.topic,
                burst_mode: req.burst_mode,
                max_concurrency,
                max_burst_depth,
                created_at: now,
            }),
            Err(rusqlite::Error::SqliteFailure(err, _))
                if err.extended_code == rusqlite::ffi::SQLITE_CONSTRAINT_UNIQUE =>
            {
                Err(AutomationError::DuplicateChannel(name))
            }
            Err(e) => Err(AutomationError::Sqlite(e)),
        }
    }

    pub fn get_channel(&self, channel_id: &str) -> Result<Option<TeamChannel>, AutomationError> {
        let guard = self.ledger.lock().unwrap();
        let row = guard
            .connection()
            .query_row(
                "SELECT id, name, topic, burst_mode, max_concurrency, max_burst_depth, created_at
                 FROM team_channels WHERE id = ?1",
                params![channel_id],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, i32>(3)?,
                        r.get::<_, i64>(4)?,
                        r.get::<_, u32>(5)?,
                        r.get::<_, String>(6)?,
                    ))
                },
            )
            .optional()?;
        match row {
            None => Ok(None),
            Some((id, name, topic, burst, max_c, max_d, created_s)) => Ok(Some(TeamChannel {
                id,
                name,
                topic,
                burst_mode: burst != 0,
                max_concurrency: max_c.max(0) as usize,
                max_burst_depth: max_d,
                created_at: parse_ts(&created_s)?,
            })),
        }
    }

    pub fn list_channels(&self) -> Result<Vec<TeamChannel>, AutomationError> {
        let guard = self.ledger.lock().unwrap();
        let mut stmt = guard.connection().prepare(
            "SELECT id, name, topic, burst_mode, max_concurrency, max_burst_depth, created_at
             FROM team_channels ORDER BY name ASC",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, i32>(3)?,
                r.get::<_, i64>(4)?,
                r.get::<_, u32>(5)?,
                r.get::<_, String>(6)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (id, name, topic, burst, max_c, max_d, created_s) = row?;
            out.push(TeamChannel {
                id,
                name,
                topic,
                burst_mode: burst != 0,
                max_concurrency: max_c.max(0) as usize,
                max_burst_depth: max_d,
                created_at: parse_ts(&created_s)?,
            });
        }
        Ok(out)
    }

    pub fn set_channel_burst_mode(
        &self,
        channel_id: &str,
        burst_mode: bool,
        max_concurrency: Option<usize>,
        max_burst_depth: Option<u32>,
    ) -> Result<TeamChannel, AutomationError> {
        let existing = self
            .get_channel(channel_id)?
            .ok_or_else(|| AutomationError::ChannelNotFound(channel_id.to_string()))?;
        let new_conc = max_concurrency.unwrap_or(existing.max_concurrency).max(1);
        let new_depth = max_burst_depth.unwrap_or(existing.max_burst_depth);
        {
            let guard = self.ledger.lock().unwrap();
            guard.connection().execute(
                "UPDATE team_channels SET burst_mode = ?1, max_concurrency = ?2, max_burst_depth = ?3
                 WHERE id = ?4",
                params![i32::from(burst_mode), new_conc as i64, new_depth, channel_id],
            )?;
        }
        Ok(TeamChannel {
            burst_mode,
            max_concurrency: new_conc,
            max_burst_depth: new_depth,
            ..existing
        })
    }

    pub fn add_member(
        &self,
        channel_id: &str,
        bot_id: &str,
        role: Option<&str>,
    ) -> Result<ChannelMember, AutomationError> {
        let bot_id = require_non_empty("bot_id", bot_id)?.to_string();
        let role = role
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("member")
            .to_string();
        let now = Utc::now();
        let now_s = format_ts(now);
        let guard = self.ledger.lock().unwrap();
        let exists: bool = guard
            .connection()
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM team_channels WHERE id = ?1)",
                params![channel_id],
                |r| r.get(0),
            )?;
        if !exists {
            return Err(AutomationError::ChannelNotFound(channel_id.to_string()));
        }
        guard.connection().execute(
            "INSERT INTO channel_members (channel_id, bot_id, role, joined_at)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(channel_id, bot_id) DO UPDATE SET role = excluded.role",
            params![channel_id, bot_id, role, now_s],
        )?;
        Ok(ChannelMember {
            channel_id: channel_id.to_string(),
            bot_id,
            role,
            joined_at: now,
        })
    }

    pub fn remove_member(&self, channel_id: &str, bot_id: &str) -> Result<bool, AutomationError> {
        let guard = self.ledger.lock().unwrap();
        let changed = guard.connection().execute(
            "DELETE FROM channel_members WHERE channel_id = ?1 AND bot_id = ?2",
            params![channel_id, bot_id],
        )?;
        Ok(changed > 0)
    }

    pub fn list_members(&self, channel_id: &str) -> Result<Vec<ChannelMember>, AutomationError> {
        let guard = self.ledger.lock().unwrap();
        let mut stmt = guard.connection().prepare(
            "SELECT channel_id, bot_id, role, joined_at
             FROM channel_members WHERE channel_id = ?1 ORDER BY bot_id ASC",
        )?;
        let rows = stmt.query_map(params![channel_id], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (cid, bot_id, role, joined_s) = row?;
            out.push(ChannelMember {
                channel_id: cid,
                bot_id,
                role,
                joined_at: parse_ts(&joined_s)?,
            });
        }
        Ok(out)
    }

    /// Posts a message to a team channel. When `reply_to_id` is set, inherits the parent's
    /// `burst_root_id` and increments `burst_depth` so Burst Mode can enforce loop bounds.
    pub fn post_message(&self, req: PostMessage) -> Result<ChannelMessage, AutomationError> {
        let sender_id = require_non_empty("sender_id", &req.sender_id)?.to_string();
        let body = require_non_empty("message body", &req.body)?.to_string();
        let id = Uuid::new_v4();
        let now = Utc::now();
        let now_s = format_ts(now);

        let guard = self.ledger.lock().unwrap();
        let conn = guard.connection();
        let exists: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM team_channels WHERE id = ?1)",
            params![req.channel_id],
            |r| r.get(0),
        )?;
        if !exists {
            return Err(AutomationError::ChannelNotFound(req.channel_id));
        }

        let (burst_root_id, burst_depth) = if let Some(parent_id) = req.reply_to_id {
            let parent: Option<(Option<String>, u32)> = conn
                .query_row(
                    "SELECT burst_root_id, burst_depth FROM channel_messages
                     WHERE id = ?1 AND channel_id = ?2",
                    params![parent_id.to_string(), req.channel_id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;
            let Some((parent_root, parent_depth)) = parent else {
                return Err(AutomationError::MessageNotFound(parent_id, req.channel_id));
            };
            let root = match parent_root {
                Some(s) => Uuid::parse_str(&s).unwrap_or(parent_id),
                None => parent_id,
            };
            (Some(root), parent_depth.saturating_add(1))
        } else {
            (None, 0)
        };

        conn.execute(
            "INSERT INTO channel_messages
                 (id, channel_id, sender_id, sender_is_bot, body, reply_to_id, burst_root_id, burst_depth, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                id.to_string(),
                req.channel_id,
                sender_id,
                i32::from(req.sender_is_bot),
                body,
                req.reply_to_id.map(|u| u.to_string()),
                burst_root_id.map(|u| u.to_string()),
                burst_depth,
                now_s,
            ],
        )?;

        Ok(ChannelMessage {
            id,
            channel_id: req.channel_id,
            sender_id,
            sender_is_bot: req.sender_is_bot,
            body,
            reply_to_id: req.reply_to_id,
            burst_root_id,
            burst_depth,
            created_at: now,
        })
    }

    pub fn list_messages(
        &self,
        channel_id: &str,
        limit: usize,
    ) -> Result<Vec<ChannelMessage>, AutomationError> {
        let guard = self.ledger.lock().unwrap();
        let mut stmt = guard.connection().prepare(
            "SELECT id, channel_id, sender_id, sender_is_bot, body, reply_to_id, burst_root_id, burst_depth, created_at
             FROM channel_messages WHERE channel_id = ?1
             ORDER BY created_at ASC, id ASC LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![channel_id, limit as i64], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, i32>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, Option<String>>(5)?,
                r.get::<_, Option<String>>(6)?,
                r.get::<_, u32>(7)?,
                r.get::<_, String>(8)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (id_s, cid, sender_id, is_bot, body, reply_s, root_s, depth, created_s) = row?;
            let id = Uuid::parse_str(&id_s)
                .map_err(|_| AutomationError::InvalidInput(format!("corrupt message id {id_s}")))?;
            out.push(ChannelMessage {
                id,
                channel_id: cid,
                sender_id,
                sender_is_bot: is_bot != 0,
                body,
                reply_to_id: reply_s.and_then(|s| Uuid::parse_str(&s).ok()),
                burst_root_id: root_s.and_then(|s| Uuid::parse_str(&s).ok()),
                burst_depth: depth,
                created_at: parse_ts(&created_s)?,
            });
        }
        Ok(out)
    }

    /// Computes a bounded, deterministic, loop-safe parallel fan-out plan for a channel message.
    ///
    /// Guarantees:
    /// - Never dispatches when `burst_mode` is disabled or `message.burst_depth >= max_burst_depth`.
    /// - Never echoes back to `message.sender_id`.
    /// - Excludes bots that have already posted inside the same `burst_root_id` chain.
    /// - Caps parallel `targets` at `min(channel.max_concurrency, concurrency_cap_override)`,
    ///   reporting overflow members in `deferred_bot_ids`.
    pub fn plan_burst_dispatch(
        &self,
        message: &ChannelMessage,
        concurrency_cap_override: Option<usize>,
    ) -> Result<BurstDispatchPlan, AutomationError> {
        let channel = self
            .get_channel(&message.channel_id)?
            .ok_or_else(|| AutomationError::ChannelNotFound(message.channel_id.clone()))?;
        let burst_root_id = message.burst_root_id.unwrap_or(message.id);
        let next_burst_depth = message.burst_depth.saturating_add(1);
        let concurrency_cap = concurrency_cap_override
            .map(|o| o.min(channel.max_concurrency))
            .unwrap_or(channel.max_concurrency);

        if !channel.burst_mode {
            return Ok(BurstDispatchPlan {
                channel_id: channel.id,
                source_message_id: message.id,
                burst_root_id,
                next_burst_depth,
                concurrency_cap,
                targets: Vec::new(),
                deferred_bot_ids: Vec::new(),
                excluded_bot_ids: Vec::new(),
                skipped_reason: Some(BurstSkipReason::BurstModeDisabled),
            });
        }

        if message.burst_depth >= channel.max_burst_depth {
            return Ok(BurstDispatchPlan {
                channel_id: channel.id,
                source_message_id: message.id,
                burst_root_id,
                next_burst_depth,
                concurrency_cap,
                targets: Vec::new(),
                deferred_bot_ids: Vec::new(),
                excluded_bot_ids: Vec::new(),
                skipped_reason: Some(BurstSkipReason::DepthLimitReached),
            });
        }

        let members: Vec<String>;
        let mut participants = HashSet::new();
        {
            let guard = self.ledger.lock().unwrap();
            let conn = guard.connection();

            let mut mstmt = conn.prepare(
                "SELECT bot_id FROM channel_members WHERE channel_id = ?1 ORDER BY bot_id ASC",
            )?;
            members = mstmt
                .query_map(params![channel.id], |r| r.get::<_, String>(0))?
                .collect::<Result<Vec<_>, _>>()?;

            // Any bot that already spoke under this burst root cannot be re-targeted (anti-loop).
            let mut pstmt = conn.prepare(
                "SELECT DISTINCT sender_id FROM channel_messages
                 WHERE channel_id = ?1 AND sender_is_bot = 1
                   AND (burst_root_id = ?2 OR id = ?2)",
            )?;
            let rows = pstmt.query_map(params![channel.id, burst_root_id.to_string()], |r| {
                r.get::<_, String>(0)
            })?;
            for r in rows {
                participants.insert(r?);
            }
        }

        let mut eligible = Vec::new();
        let mut excluded_bot_ids = Vec::new();
        for bot_id in members {
            let is_self_echo = bot_id == message.sender_id;
            let already_spoke = participants.contains(&bot_id);
            if is_self_echo || already_spoke {
                excluded_bot_ids.push(bot_id);
            } else {
                eligible.push(bot_id);
            }
        }

        if eligible.is_empty() {
            return Ok(BurstDispatchPlan {
                channel_id: channel.id,
                source_message_id: message.id,
                burst_root_id,
                next_burst_depth,
                concurrency_cap,
                targets: Vec::new(),
                deferred_bot_ids: Vec::new(),
                excluded_bot_ids,
                skipped_reason: Some(BurstSkipReason::NoEligibleTargets),
            });
        }

        if concurrency_cap == 0 {
            return Ok(BurstDispatchPlan {
                channel_id: channel.id,
                source_message_id: message.id,
                burst_root_id,
                next_burst_depth,
                concurrency_cap: 0,
                targets: Vec::new(),
                deferred_bot_ids: eligible,
                excluded_bot_ids,
                skipped_reason: Some(BurstSkipReason::ConcurrencyCapZero),
            });
        }

        let split = eligible.len().min(concurrency_cap);
        let deferred_bot_ids = eligible.split_off(split);
        let targets = eligible
            .into_iter()
            .map(|bot_id| BurstTarget {
                dispatch_id: Uuid::new_v4(),
                channel_id: channel.id.clone(),
                bot_id,
                source_message_id: message.id,
                burst_root_id,
                next_burst_depth,
                prompt: message.body.clone(),
            })
            .collect();

        Ok(BurstDispatchPlan {
            channel_id: channel.id,
            source_message_id: message.id,
            burst_root_id,
            next_burst_depth,
            concurrency_cap,
            targets,
            deferred_bot_ids,
            excluded_bot_ids,
            skipped_reason: None,
        })
    }

    // -- Event Triggers -----------------------------------------------------

    pub fn create_trigger(&self, req: CreateTrigger) -> Result<AutomationTrigger, AutomationError> {
        let name = require_non_empty("trigger name", &req.name)?.to_string();
        let topic = require_non_empty("on_event_topic", &req.on_event_topic)?.to_string();
        let bot_id = require_non_empty("bot_id", &req.bot_id)?.to_string();
        let template = require_non_empty("prompt_template", &req.prompt_template)?.to_string();
        if req.cooldown_seconds < 0 {
            return Err(AutomationError::InvalidInput(
                "cooldown_seconds cannot be negative".into(),
            ));
        }
        let payload_contains = req
            .payload_contains
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());

        let id = Uuid::new_v4();
        let now = Utc::now();
        let now_s = format_ts(now);

        let guard = self.ledger.lock().unwrap();
        guard.connection().execute(
            "INSERT INTO automation_triggers
                 (id, name, on_event_topic, payload_contains, bot_id, prompt_template,
                  enabled, cooldown_seconds, last_fired_at, fire_count, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, NULL, 0, ?9)",
            params![
                id.to_string(),
                name,
                topic,
                payload_contains,
                bot_id,
                template,
                i32::from(req.enabled),
                req.cooldown_seconds,
                now_s,
            ],
        )?;

        Ok(AutomationTrigger {
            id,
            name,
            on_event_topic: topic,
            payload_contains,
            bot_id,
            prompt_template: template,
            enabled: req.enabled,
            cooldown_seconds: req.cooldown_seconds,
            last_fired_at: None,
            fire_count: 0,
            created_at: now,
        })
    }

    pub fn get_trigger(&self, trigger_id: Uuid) -> Result<Option<AutomationTrigger>, AutomationError> {
        let guard = self.ledger.lock().unwrap();
        let row = guard
            .connection()
            .query_row(
                "SELECT id, name, on_event_topic, payload_contains, bot_id, prompt_template,
                        enabled, cooldown_seconds, last_fired_at, fire_count, created_at
                 FROM automation_triggers WHERE id = ?1",
                params![trigger_id.to_string()],
                row_to_trigger_tuple,
            )
            .optional()?;
        row.map(tuple_to_trigger).transpose()
    }

    pub fn list_triggers(&self) -> Result<Vec<AutomationTrigger>, AutomationError> {
        let guard = self.ledger.lock().unwrap();
        let mut stmt = guard.connection().prepare(
            "SELECT id, name, on_event_topic, payload_contains, bot_id, prompt_template,
                    enabled, cooldown_seconds, last_fired_at, fire_count, created_at
             FROM automation_triggers ORDER BY created_at ASC, id ASC",
        )?;
        let rows = stmt.query_map([], row_to_trigger_tuple)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(tuple_to_trigger(r?)?);
        }
        Ok(out)
    }

    pub fn set_trigger_enabled(
        &self,
        trigger_id: Uuid,
        enabled: bool,
    ) -> Result<(), AutomationError> {
        let guard = self.ledger.lock().unwrap();
        let changed = guard.connection().execute(
            "UPDATE automation_triggers SET enabled = ?1 WHERE id = ?2",
            params![i32::from(enabled), trigger_id.to_string()],
        )?;
        if changed == 0 {
            return Err(AutomationError::TriggerNotFound(trigger_id));
        }
        Ok(())
    }

    pub fn delete_trigger(&self, trigger_id: Uuid) -> Result<bool, AutomationError> {
        let guard = self.ledger.lock().unwrap();
        let changed = guard.connection().execute(
            "DELETE FROM automation_triggers WHERE id = ?1",
            params![trigger_id.to_string()],
        )?;
        Ok(changed > 0)
    }

    /// Evaluates enabled triggers against `(topic, payload)` using the current UTC time.
    pub fn evaluate_event(
        &self,
        topic: &str,
        payload: &str,
    ) -> Result<Vec<TriggeredJob>, AutomationError> {
        self.evaluate_event_at(topic, payload, Utc::now())
    }

    /// Transactionally evaluates enabled triggers against `(topic, payload)` at `now`, stamping
    /// `last_fired_at` and enforcing per-trigger cooldowns to prevent trigger storms.
    pub fn evaluate_event_at(
        &self,
        topic: &str,
        payload: &str,
        now: DateTime<Utc>,
    ) -> Result<Vec<TriggeredJob>, AutomationError> {
        let now_s = format_ts(now);
        let mut guard = self.ledger.lock().unwrap();
        let tx = guard
            .connection_mut()
            .transaction_with_behavior(TransactionBehavior::Immediate)?;

        let candidates = {
            let mut stmt = tx.prepare(
                "SELECT id, name, on_event_topic, payload_contains, bot_id, prompt_template,
                        cooldown_seconds, last_fired_at
                 FROM automation_triggers WHERE enabled = 1 ORDER BY created_at ASC, id ASC",
            )?;
            let rows = stmt.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, Option<String>>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, String>(5)?,
                    r.get::<_, i64>(6)?,
                    r.get::<_, Option<String>>(7)?,
                ))
            })?;
            rows.collect::<Result<Vec<_>, _>>()?
        };

        let mut fired = Vec::new();
        for (id_s, name, pattern, filter, bot_id, template, cooldown_secs, last_fired_s) in
            candidates
        {
            if !topic_matches(&pattern, topic) {
                continue;
            }
            if let Some(needle) = &filter
                && !payload.contains(needle.as_str())
            {
                continue;
            }
            if cooldown_secs > 0
                && let Some(last_s) = &last_fired_s
            {
                let last_dt = parse_ts(last_s)?;
                if now < last_dt + Duration::seconds(cooldown_secs) {
                    continue;
                }
            }

            let trigger_id = Uuid::parse_str(&id_s)
                .map_err(|_| AutomationError::InvalidInput(format!("corrupt trigger id {id_s}")))?;
            tx.execute(
                "UPDATE automation_triggers
                 SET last_fired_at = ?1, fire_count = fire_count + 1
                 WHERE id = ?2",
                params![now_s, id_s],
            )?;
            fired.push(TriggeredJob {
                trigger_id,
                trigger_name: name,
                bot_id,
                topic: topic.to_string(),
                prompt: render_prompt(&template, topic, payload),
                fired_at: now,
            });
        }

        tx.commit()?;
        Ok(fired)
    }

    // -- Scheduled Jobs -----------------------------------------------------

    pub fn create_scheduled_job(
        &self,
        req: CreateScheduledJob,
    ) -> Result<ScheduledJob, AutomationError> {
        let name = require_non_empty("job name", &req.name)?.to_string();
        let bot_id = require_non_empty("bot_id", &req.bot_id)?.to_string();
        let prompt = require_non_empty("prompt", &req.prompt)?.to_string();
        if let Some(interval) = req.interval_seconds
            && interval <= 0
        {
            return Err(AutomationError::InvalidInput(
                "interval_seconds must be greater than zero".into(),
            ));
        }

        let id = Uuid::new_v4();
        let now = Utc::now();
        let now_s = format_ts(now);
        let next_run_s = format_ts(req.next_run_at);

        let guard = self.ledger.lock().unwrap();
        guard.connection().execute(
            "INSERT INTO scheduled_jobs
                 (id, name, bot_id, prompt, next_run_at, interval_seconds, enabled, last_run_at, run_count, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, NULL, 0, ?8)",
            params![
                id.to_string(),
                name,
                bot_id,
                prompt,
                next_run_s,
                req.interval_seconds,
                i32::from(req.enabled),
                now_s,
            ],
        )?;

        Ok(ScheduledJob {
            id,
            name,
            bot_id,
            prompt,
            next_run_at: req.next_run_at,
            interval_seconds: req.interval_seconds,
            enabled: req.enabled,
            last_run_at: None,
            run_count: 0,
            created_at: now,
        })
    }

    pub fn get_scheduled_job(&self, job_id: Uuid) -> Result<Option<ScheduledJob>, AutomationError> {
        let guard = self.ledger.lock().unwrap();
        let row = guard
            .connection()
            .query_row(
                "SELECT id, name, bot_id, prompt, next_run_at, interval_seconds,
                        enabled, last_run_at, run_count, created_at
                 FROM scheduled_jobs WHERE id = ?1",
                params![job_id.to_string()],
                row_to_job_tuple,
            )
            .optional()?;
        row.map(tuple_to_job).transpose()
    }

    pub fn list_scheduled_jobs(&self) -> Result<Vec<ScheduledJob>, AutomationError> {
        let guard = self.ledger.lock().unwrap();
        let mut stmt = guard.connection().prepare(
            "SELECT id, name, bot_id, prompt, next_run_at, interval_seconds,
                    enabled, last_run_at, run_count, created_at
             FROM scheduled_jobs ORDER BY next_run_at ASC, id ASC",
        )?;
        let rows = stmt.query_map([], row_to_job_tuple)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(tuple_to_job(r?)?);
        }
        Ok(out)
    }

    pub fn set_scheduled_job_enabled(
        &self,
        job_id: Uuid,
        enabled: bool,
    ) -> Result<(), AutomationError> {
        let guard = self.ledger.lock().unwrap();
        let changed = guard.connection().execute(
            "UPDATE scheduled_jobs SET enabled = ?1 WHERE id = ?2",
            params![i32::from(enabled), job_id.to_string()],
        )?;
        if changed == 0 {
            return Err(AutomationError::JobNotFound(job_id));
        }
        Ok(())
    }

    pub fn delete_scheduled_job(&self, job_id: Uuid) -> Result<bool, AutomationError> {
        let guard = self.ledger.lock().unwrap();
        let changed = guard.connection().execute(
            "DELETE FROM scheduled_jobs WHERE id = ?1",
            params![job_id.to_string()],
        )?;
        Ok(changed > 0)
    }

    /// Atomically claims all enabled jobs due at or before `now`.
    ///
    /// Uses an `IMMEDIATE` SQLite transaction so concurrent callers cannot double-claim a job:
    /// recurring jobs advance `next_run_at` strictly past `now` (skipping missed intervals to
    /// prevent catch-up storms), while one-shot jobs are marked `enabled = 0`.
    pub fn claim_due_jobs(&self, now: DateTime<Utc>) -> Result<Vec<ClaimedJob>, AutomationError> {
        let now_s = format_ts(now);
        let mut guard = self.ledger.lock().unwrap();
        let tx = guard
            .connection_mut()
            .transaction_with_behavior(TransactionBehavior::Immediate)?;

        let due = {
            let mut stmt = tx.prepare(
                "SELECT id, name, bot_id, prompt, next_run_at, interval_seconds
                 FROM scheduled_jobs
                 WHERE enabled = 1 AND next_run_at <= ?1
                 ORDER BY next_run_at ASC, id ASC",
            )?;
            let rows = stmt.query_map(params![now_s], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, Option<i64>>(5)?,
                ))
            })?;
            rows.collect::<Result<Vec<_>, _>>()?
        };

        let mut claimed = Vec::with_capacity(due.len());
        for (id_s, name, bot_id, prompt, scheduled_s, interval_opt) in due {
            let job_id = Uuid::parse_str(&id_s)
                .map_err(|_| AutomationError::InvalidInput(format!("corrupt job id {id_s}")))?;
            let scheduled_for = parse_ts(&scheduled_s)?;

            let (next_run_at, is_one_shot) = match interval_opt {
                Some(interval_secs) => {
                    let next_dt = advance_next_run(scheduled_for, interval_secs, now);
                    tx.execute(
                        "UPDATE scheduled_jobs
                         SET next_run_at = ?1, last_run_at = ?2, run_count = run_count + 1
                         WHERE id = ?3",
                        params![format_ts(next_dt), now_s, id_s],
                    )?;
                    (Some(next_dt), false)
                }
                None => {
                    tx.execute(
                        "UPDATE scheduled_jobs
                         SET enabled = 0, last_run_at = ?1, run_count = run_count + 1
                         WHERE id = ?2",
                        params![now_s, id_s],
                    )?;
                    (None, true)
                }
            };

            claimed.push(ClaimedJob {
                job_id,
                name,
                bot_id,
                prompt,
                scheduled_for,
                claimed_at: now,
                next_run_at,
                is_one_shot,
            });
        }

        tx.commit()?;
        Ok(claimed)
    }
}

type TriggerRow = (
    String,
    String,
    String,
    Option<String>,
    String,
    String,
    i32,
    i64,
    Option<String>,
    i64,
    String,
);

fn row_to_trigger_tuple(r: &rusqlite::Row<'_>) -> rusqlite::Result<TriggerRow> {
    Ok((
        r.get(0)?,
        r.get(1)?,
        r.get(2)?,
        r.get(3)?,
        r.get(4)?,
        r.get(5)?,
        r.get(6)?,
        r.get(7)?,
        r.get(8)?,
        r.get(9)?,
        r.get(10)?,
    ))
}

fn tuple_to_trigger(t: TriggerRow) -> Result<AutomationTrigger, AutomationError> {
    let (id_s, name, topic, filter, bot_id, template, enabled, cooldown, last_s, count, created_s) =
        t;
    let id = Uuid::parse_str(&id_s)
        .map_err(|_| AutomationError::InvalidInput(format!("corrupt trigger id {id_s}")))?;
    Ok(AutomationTrigger {
        id,
        name,
        on_event_topic: topic,
        payload_contains: filter,
        bot_id,
        prompt_template: template,
        enabled: enabled != 0,
        cooldown_seconds: cooldown,
        last_fired_at: last_s.as_deref().map(parse_ts).transpose()?,
        fire_count: count.max(0) as u64,
        created_at: parse_ts(&created_s)?,
    })
}

type JobRow = (
    String,
    String,
    String,
    String,
    String,
    Option<i64>,
    i32,
    Option<String>,
    i64,
    String,
);

fn row_to_job_tuple(r: &rusqlite::Row<'_>) -> rusqlite::Result<JobRow> {
    Ok((
        r.get(0)?,
        r.get(1)?,
        r.get(2)?,
        r.get(3)?,
        r.get(4)?,
        r.get(5)?,
        r.get(6)?,
        r.get(7)?,
        r.get(8)?,
        r.get(9)?,
    ))
}

fn tuple_to_job(t: JobRow) -> Result<ScheduledJob, AutomationError> {
    let (id_s, name, bot_id, prompt, next_s, interval, enabled, last_s, count, created_s) = t;
    let id = Uuid::parse_str(&id_s)
        .map_err(|_| AutomationError::InvalidInput(format!("corrupt job id {id_s}")))?;
    Ok(ScheduledJob {
        id,
        name,
        bot_id,
        prompt,
        next_run_at: parse_ts(&next_s)?,
        interval_seconds: interval,
        enabled: enabled != 0,
        last_run_at: last_s.as_deref().map(parse_ts).transpose()?,
        run_count: count.max(0) as u64,
        created_at: parse_ts(&created_s)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mem_hub() -> AutomationHub {
        let ledger = Arc::new(Mutex::new(SqlLedger::open_in_memory().unwrap()));
        AutomationHub::new(ledger).unwrap()
    }

    #[test]
    fn channels_membership_messages_and_duplicate_rejection() {
        let hub = mem_hub();
        let ch = hub
            .create_channel(CreateChannel {
                id: Some("room-art".into()),
                name: "concept-art".into(),
                topic: "Key art iteration".into(),
                burst_mode: false,
                max_concurrency: Some(3),
                max_burst_depth: Some(1),
            })
            .unwrap();
        assert_eq!(ch.id, "room-art");
        assert!(!ch.burst_mode);
        assert_eq!(hub.list_channels().unwrap().len(), 1);

        let dup = hub.create_channel(CreateChannel {
            id: None,
            name: "concept-art".into(),
            topic: "dup".into(),
            burst_mode: false,
            max_concurrency: None,
            max_burst_depth: None,
        });
        assert!(matches!(dup, Err(AutomationError::DuplicateChannel(_))));

        hub.add_member("room-art", "palette", Some("lead")).unwrap();
        hub.add_member("room-art", "codemonkey", None).unwrap();
        hub.add_member("room-art", "critic", None).unwrap();
        assert_eq!(hub.list_members("room-art").unwrap().len(), 3);
        assert!(hub.remove_member("room-art", "critic").unwrap());
        assert!(!hub.remove_member("room-art", "critic").unwrap());
        assert_eq!(hub.list_members("room-art").unwrap().len(), 2);

        let m1 = hub
            .post_message(PostMessage {
                channel_id: "room-art".into(),
                sender_id: "user".into(),
                sender_is_bot: false,
                body: "Draft a neon skyline".into(),
                reply_to_id: None,
            })
            .unwrap();
        let m2 = hub
            .post_message(PostMessage {
                channel_id: "room-art".into(),
                sender_id: "palette".into(),
                sender_is_bot: true,
                body: "On it!".into(),
                reply_to_id: Some(m1.id),
            })
            .unwrap();
        assert_eq!(m2.burst_root_id, Some(m1.id));
        assert_eq!(m2.burst_depth, 1);

        let msgs = hub.list_messages("room-art", 10).unwrap();
        assert_eq!(msgs.len(), 2);
        assert_eq!(msgs[0].id, m1.id);
        assert_eq!(msgs[1].id, m2.id);

        // Burst mode off -> plan dispatches nothing.
        let plan = hub.plan_burst_dispatch(&m1, None).unwrap();
        assert!(plan.targets.is_empty());
        assert_eq!(plan.skipped_reason, Some(BurstSkipReason::BurstModeDisabled));
    }

    #[test]
    fn burst_mode_respects_concurrency_cap_self_echo_and_anti_loop() {
        let hub = mem_hub();
        hub.create_channel(CreateChannel {
            id: Some("war-room".into()),
            name: "war-room".into(),
            topic: "Parallel brainstorming".into(),
            burst_mode: true,
            max_concurrency: Some(2),
            max_burst_depth: Some(2),
        })
        .unwrap();

        for bot in ["alpha", "beta", "gamma", "delta"] {
            hub.add_member("war-room", bot, None).unwrap();
        }

        // Human root message fans out deterministically, capped at 2 concurrent targets.
        let root = hub
            .post_message(PostMessage {
                channel_id: "war-room".into(),
                sender_id: "human".into(),
                sender_is_bot: false,
                body: "Brainstorm launch names".into(),
                reply_to_id: None,
            })
            .unwrap();

        let p1 = hub.plan_burst_dispatch(&root, None).unwrap();
        assert_eq!(p1.skipped_reason, None);
        assert_eq!(
            p1.targets.iter().map(|t| t.bot_id.as_str()).collect::<Vec<_>>(),
            vec!["alpha", "beta"]
        );
        assert_eq!(p1.deferred_bot_ids, vec!["delta", "gamma"]);
        assert!(p1.excluded_bot_ids.is_empty());

        // Targets convert cleanly into team.envelope/v1 Delegate envelopes.
        let env = p1.targets[0].to_delegate_envelope("coordinator").unwrap();
        assert!(matches!(env, AgentEnvelope::Delegate { ref to_bot, .. } if to_bot == "alpha"));
        assert_eq!(
            p1.targets[0].to_delegate_envelope("alpha"),
            Err(TeamPortError::SelfDelegation("alpha".into()))
        );

        // Tighter override caps concurrency further without exceeding channel max.
        let capped = hub.plan_burst_dispatch(&root, Some(1)).unwrap();
        assert_eq!(capped.targets.len(), 1);
        assert_eq!(capped.deferred_bot_ids.len(), 3);
        let over_max = hub.plan_burst_dispatch(&root, Some(99)).unwrap();
        assert_eq!(over_max.targets.len(), 2);
        let zero_cap = hub.plan_burst_dispatch(&root, Some(0)).unwrap();
        assert!(zero_cap.targets.is_empty());
        assert_eq!(zero_cap.skipped_reason, Some(BurstSkipReason::ConcurrencyCapZero));

        // Bot `alpha` replies to root -> self-echo excluded, remaining bots still eligible.
        let alpha_reply = hub
            .post_message(PostMessage {
                channel_id: "war-room".into(),
                sender_id: "alpha".into(),
                sender_is_bot: true,
                body: "How about Starcat?".into(),
                reply_to_id: Some(root.id),
            })
            .unwrap();
        assert_eq!(alpha_reply.burst_depth, 1);

        let p2 = hub.plan_burst_dispatch(&alpha_reply, None).unwrap();
        assert_eq!(p2.excluded_bot_ids, vec!["alpha"]);
        assert_eq!(
            p2.targets.iter().map(|t| t.bot_id.as_str()).collect::<Vec<_>>(),
            vec!["beta", "delta"]
        );
        assert_eq!(p2.deferred_bot_ids, vec!["gamma"]);

        // Bot `beta` replies at depth 2 == max_burst_depth -> anti-loop stops further fan-out.
        let beta_reply = hub
            .post_message(PostMessage {
                channel_id: "war-room".into(),
                sender_id: "beta".into(),
                sender_is_bot: true,
                body: "Love Starcat!".into(),
                reply_to_id: Some(alpha_reply.id),
            })
            .unwrap();
        assert_eq!(beta_reply.burst_depth, 2);

        let p3 = hub.plan_burst_dispatch(&beta_reply, None).unwrap();
        assert!(p3.targets.is_empty());
        assert_eq!(p3.skipped_reason, Some(BurstSkipReason::DepthLimitReached));

        // Even if max_burst_depth is raised later, bots that already spoke in the burst are excluded.
        hub.set_channel_burst_mode("war-room", true, Some(4), Some(5))
            .unwrap();
        let p4 = hub.plan_burst_dispatch(&beta_reply, None).unwrap();
        assert_eq!(p4.excluded_bot_ids, vec!["alpha", "beta"]);
        assert_eq!(
            p4.targets.iter().map(|t| t.bot_id.as_str()).collect::<Vec<_>>(),
            vec!["delta", "gamma"]
        );
    }

    #[test]
    fn triggers_filter_events_and_prevent_cooldown_storms() {
        let hub = mem_hub();
        let t_build = hub
            .create_trigger(CreateTrigger {
                name: "build-failed-alert".into(),
                on_event_topic: "ci.*".into(),
                payload_contains: Some("FAILED".into()),
                bot_id: "codemonkey".into(),
                prompt_template: "Investigate {topic}: {payload}".into(),
                enabled: true,
                cooldown_seconds: 60,
            })
            .unwrap();
        let t_disabled = hub
            .create_trigger(CreateTrigger {
                name: "muted".into(),
                on_event_topic: "ci.build".into(),
                payload_contains: None,
                bot_id: "critic".into(),
                prompt_template: "Ignore me".into(),
                enabled: false,
                cooldown_seconds: 0,
            })
            .unwrap();

        let t0 = Utc::now();

        // Non-matching topic / substring filter produce nothing.
        assert!(hub.evaluate_event_at("deploy.ok", "FAILED", t0).unwrap().is_empty());
        assert!(hub.evaluate_event_at("ci.build", "PASSED", t0).unwrap().is_empty());
        // Wildcard `ci.*` must require a dot boundary.
        assert!(hub.evaluate_event_at("ci_other", "FAILED", t0).unwrap().is_empty());

        // Matching event fires exactly once (disabled trigger stays silent).
        let fired1 = hub
            .evaluate_event_at("ci.build", "job-7 FAILED", t0)
            .unwrap();
        assert_eq!(fired1.len(), 1);
        assert_eq!(fired1[0].trigger_id, t_build.id);
        assert_eq!(fired1[0].bot_id, "codemonkey");
        assert_eq!(fired1[0].prompt, "Investigate ci.build: job-7 FAILED");

        // Storm during cooldown window is suppressed.
        for offset in [0, 10, 59] {
            let suppressed = hub
                .evaluate_event_at("ci.test", "FAILED again", t0 + Duration::seconds(offset))
                .unwrap();
            assert!(suppressed.is_empty(), "offset {offset}s should cool down");
        }

        // At cooldown boundary (t0 + 60s), trigger fires again and increments fire_count.
        let fired2 = hub
            .evaluate_event_at("ci.test", "FAILED once more", t0 + Duration::seconds(60))
            .unwrap();
        assert_eq!(fired2.len(), 1);

        let updated = hub.get_trigger(t_build.id).unwrap().unwrap();
        assert_eq!(updated.fire_count, 2);
        assert_eq!(updated.last_fired_at, Some(t0 + Duration::seconds(60)));

        // Re-enabling disabled trigger works and delete removes it.
        hub.set_trigger_enabled(t_disabled.id, true).unwrap();
        let fired3 = hub
            .evaluate_event_at("ci.build", "FAILED", t0 + Duration::seconds(120))
            .unwrap();
        assert_eq!(fired3.len(), 2);
        assert!(hub.delete_trigger(t_disabled.id).unwrap());
        assert_eq!(hub.list_triggers().unwrap().len(), 1);
    }

    #[test]
    fn scheduled_jobs_claim_transactionally_for_one_shot_and_recurring() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("automation.db");
        let ledger = Arc::new(Mutex::new(SqlLedger::open(&db_path).unwrap()));
        let hub = AutomationHub::new(ledger).unwrap();

        let base = DateTime::parse_from_rfc3339("2026-12-24T12:00:00Z")
            .unwrap()
            .with_timezone(&Utc);

        let one_shot = hub
            .create_scheduled_job(CreateScheduledJob {
                name: "send-release-note".into(),
                bot_id: "scribe".into(),
                prompt: "Publish release summary".into(),
                next_run_at: base,
                interval_seconds: None,
                enabled: true,
            })
            .unwrap();
        let recurring = hub
            .create_scheduled_job(CreateScheduledJob {
                name: "daily-standup".into(),
                bot_id: "producer".into(),
                prompt: "Summarize active branches".into(),
                next_run_at: base,
                interval_seconds: Some(300),
                enabled: true,
            })
            .unwrap();
        let future = hub
            .create_scheduled_job(CreateScheduledJob {
                name: "later".into(),
                bot_id: "producer".into(),
                prompt: "Not due yet".into(),
                next_run_at: base + Duration::seconds(600),
                interval_seconds: Some(600),
                enabled: true,
            })
            .unwrap();

        // Nothing due before base.
        assert!(
            hub.claim_due_jobs(base - Duration::seconds(1))
                .unwrap()
                .is_empty()
        );

        // At base, one-shot and recurring are claimed atomically; future stays queued.
        let claimed = hub.claim_due_jobs(base).unwrap();
        assert_eq!(claimed.len(), 2);
        let c_one = claimed.iter().find(|c| c.job_id == one_shot.id).unwrap();
        assert!(c_one.is_one_shot);
        assert_eq!(c_one.next_run_at, None);
        let c_rec = claimed.iter().find(|c| c.job_id == recurring.id).unwrap();
        assert!(!c_rec.is_one_shot);
        assert_eq!(c_rec.next_run_at, Some(base + Duration::seconds(300)));

        // Re-claiming immediately returns empty (no duplicate execution).
        assert!(hub.claim_due_jobs(base).unwrap().is_empty());

        // One-shot is disabled after running; recurring stays enabled.
        let one_row = hub.get_scheduled_job(one_shot.id).unwrap().unwrap();
        assert!(!one_row.enabled);
        assert_eq!(one_row.run_count, 1);
        assert_eq!(one_row.last_run_at, Some(base));

        // Catch-up jump past multiple intervals advances strictly past `now` without storming.
        let late = base + Duration::seconds(1_000);
        let claimed_late = hub.claim_due_jobs(late).unwrap();
        assert_eq!(claimed_late.len(), 2);
        let r_late = claimed_late.iter().find(|c| c.job_id == recurring.id).unwrap();
        assert_eq!(r_late.next_run_at, Some(base + Duration::seconds(1_200)));
        let f_late = claimed_late.iter().find(|c| c.job_id == future.id).unwrap();
        assert_eq!(f_late.next_run_at, Some(base + Duration::seconds(1_200)));
        assert!(hub.claim_due_jobs(late).unwrap().is_empty());

        // Reopening the WAL database preserves state and applied migration revision.
        drop(hub);
        let reopened_ledger = Arc::new(Mutex::new(SqlLedger::open(&db_path).unwrap()));
        let revisions = reopened_ledger.lock().unwrap().applied_revisions().unwrap();
        assert_eq!(revisions.len(), 1);
        assert_eq!(revisions[0].block_id, SQL_BLOCK_ID);
        let reopened = AutomationHub::new(reopened_ledger).unwrap();
        assert_eq!(reopened.list_scheduled_jobs().unwrap().len(), 3);
        let rec_after = reopened.get_scheduled_job(recurring.id).unwrap().unwrap();
        assert_eq!(rec_after.run_count, 2);
    }

    #[test]
    fn validates_inputs_for_triggers_and_jobs() {
        let hub = mem_hub();
        assert!(matches!(
            hub.create_trigger(CreateTrigger {
                name: "bad".into(),
                on_event_topic: "t".into(),
                payload_contains: None,
                bot_id: "b".into(),
                prompt_template: "p".into(),
                enabled: true,
                cooldown_seconds: -5,
            }),
            Err(AutomationError::InvalidInput(_))
        ));
        assert!(matches!(
            hub.create_scheduled_job(CreateScheduledJob {
                name: "bad".into(),
                bot_id: "b".into(),
                prompt: "p".into(),
                next_run_at: Utc::now(),
                interval_seconds: Some(0),
                enabled: true,
            }),
            Err(AutomationError::InvalidInput(_))
        ));
    }
}
