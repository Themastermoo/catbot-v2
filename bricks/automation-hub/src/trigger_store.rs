//! Triggers, as kept.

use std::sync::{Arc, Mutex};

use chrono::{DateTime, Utc};
use rusqlite::{Row, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sql_ledger::{LedgerError, SqlLedger};
use uuid::Uuid;

use crate::channel_store::stamp;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TriggerKind {
    /// Something happened in Catbot.
    Event,
    /// Another app calls its address.
    Webhook,
    Email,
    /// Something happened in a connected app.
    App,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Trigger {
    pub id: Uuid,
    pub kind: TriggerKind,
    pub name: String,
    pub bot_id: String,
    /// What the bot is asked to do each time.
    #[serde(rename = "prompt")]
    pub prompt_template: String,
    /// For an event: `turn.finished`, or `turn.*`.
    pub on_event_topic: String,
    pub payload_contains: Option<String>,
    /// For mail: `from`, `subject`, `folder`. For an app: `app`, `event`.
    pub filter: Value,
    pub enabled: bool,
    pub cooldown_seconds: i64,
    pub last_fired_at: Option<String>,
    pub fire_count: i64,
    /// The end of a webhook's key. The key itself is shown once and not kept.
    pub key_last4: Option<String>,
    pub problem: Option<String>,
    pub created_by: String,
    pub created_at: String,
}

pub(crate) struct TriggerStore {
    ledger: Arc<Mutex<SqlLedger>>,
}

const COLUMNS: &str = "id, kind, name, bot_id, prompt_template, on_event_topic, payload_contains, filter_json, enabled,
    cooldown_seconds, last_fired_at, fire_count, hook_last4, problem, created_by, created_at";

fn read(r: &Row<'_>) -> rusqlite::Result<Trigger> {
    Ok(Trigger {
        id: Uuid::parse_str(&r.get::<_, String>(0)?).unwrap_or_default(),
        kind: serde_json::from_value(json!(r.get::<_, String>(1)?)).unwrap_or(TriggerKind::Event),
        name: r.get(2)?,
        bot_id: r.get(3)?,
        prompt_template: r.get(4)?,
        on_event_topic: r.get(5)?,
        payload_contains: r.get(6)?,
        filter: serde_json::from_str(&r.get::<_, String>(7)?).unwrap_or_default(),
        enabled: r.get(8)?,
        cooldown_seconds: r.get(9)?,
        last_fired_at: r.get(10)?,
        fire_count: r.get(11)?,
        key_last4: r.get(12)?,
        problem: r.get(13)?,
        created_by: r.get(14)?,
        created_at: r.get(15)?,
    })
}

pub(crate) fn hash(key: &str) -> String {
    Sha256::digest(key.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

impl TriggerStore {
    pub fn new(ledger: Arc<Mutex<SqlLedger>>) -> Result<Self, LedgerError> {
        ledger.lock().unwrap().apply_migrations(&crate::migrations())?;
        Ok(Self { ledger })
    }

    fn some(&self, tail: &str, args: impl rusqlite::Params) -> Vec<Trigger> {
        let guard = self.ledger.lock().unwrap();
        let Ok(mut stmt) = guard.connection().prepare(&format!("SELECT {COLUMNS} FROM automation_triggers {tail}")) else { return Vec::new() };
        let Ok(rows) = stmt.query_map(args, read) else { return Vec::new() };
        rows.flatten().collect()
    }

    fn run(&self, sql: &str, args: impl rusqlite::Params) -> Result<usize, String> {
        self.ledger.lock().unwrap().connection().execute(sql, args).map_err(|e| format!("Catbot could not save it: {e}"))
    }

    pub fn list(&self) -> Vec<Trigger> {
        self.some("ORDER BY created_at, id", [])
    }

    pub fn on(&self, kind: TriggerKind) -> Vec<Trigger> {
        self.list().into_iter().filter(|t| t.enabled && t.kind == kind).collect()
    }

    pub fn get(&self, id: Uuid) -> Option<Trigger> {
        self.some("WHERE id = ?1", params![id.to_string()]).pop()
    }

    pub fn by_key(&self, key: &str) -> Option<Trigger> {
        self.some("WHERE kind = 'webhook' AND hook_hash = ?1", params![hash(key)]).pop()
    }

    pub fn save(&self, t: &Trigger) -> Result<(), String> {
        self.run(
            &format!(
                "INSERT INTO automation_triggers ({COLUMNS}) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)
                 ON CONFLICT(id) DO UPDATE SET name = excluded.name, bot_id = excluded.bot_id, prompt_template = excluded.prompt_template,
                     on_event_topic = excluded.on_event_topic, payload_contains = excluded.payload_contains, filter_json = excluded.filter_json,
                     enabled = excluded.enabled, cooldown_seconds = excluded.cooldown_seconds, problem = excluded.problem"
            ),
            params![
                t.id.to_string(),
                json!(t.kind).as_str(),
                t.name,
                t.bot_id,
                t.prompt_template,
                t.on_event_topic,
                t.payload_contains,
                t.filter.to_string(),
                t.enabled,
                t.cooldown_seconds,
                t.last_fired_at,
                t.fire_count,
                t.key_last4,
                t.problem,
                t.created_by,
                t.created_at,
            ],
        )
        .map(|_| ())
    }

    pub fn set_key(&self, id: Uuid, key: &str) -> Result<(), String> {
        self.run(
            "UPDATE automation_triggers SET hook_hash = ?1, hook_last4 = ?2 WHERE id = ?3 AND kind = 'webhook'",
            params![hash(key), &key[key.len() - 4..], id.to_string()],
        )
        .map(|_| ())
    }

    pub fn delete(&self, id: Uuid) -> bool {
        self.run("DELETE FROM automation_triggers WHERE id = ?1", params![id.to_string()]).is_ok_and(|n| n > 0)
    }

    pub fn trouble(&self, id: Uuid, enabled: bool, problem: Option<&str>) {
        let _ = self.run("UPDATE automation_triggers SET enabled = ?1, problem = ?2 WHERE id = ?3", params![enabled, problem, id.to_string()]);
    }

    /// Counts a start, unless it is still cooling down. One statement, so two events cannot both
    /// pass.
    pub fn fire(&self, t: &Trigger, now: DateTime<Utc>) -> bool {
        let last = now - chrono::Duration::seconds(t.cooldown_seconds);
        let text = |at: DateTime<Utc>| at.to_rfc3339_opts(chrono::SecondsFormat::Nanos, true);
        self.run(
            "UPDATE automation_triggers SET last_fired_at = ?1, fire_count = fire_count + 1
             WHERE id = ?2 AND enabled = 1 AND (cooldown_seconds = 0 OR last_fired_at IS NULL OR last_fired_at <= ?3)",
            params![text(now), t.id.to_string(), text(last)],
        )
        .is_ok_and(|n| n > 0)
    }

    pub fn blank(kind: TriggerKind, by: &str) -> Trigger {
        Trigger {
            id: Uuid::new_v4(),
            kind,
            name: String::new(),
            bot_id: String::new(),
            prompt_template: String::new(),
            on_event_topic: String::new(),
            payload_contains: None,
            filter: json!({}),
            enabled: true,
            cooldown_seconds: 0,
            last_fired_at: None,
            fire_count: 0,
            key_last4: None,
            problem: None,
            created_by: by.into(),
            created_at: stamp(),
        }
    }
}
