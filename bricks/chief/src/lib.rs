//! The Chief of Staff (`chief.staff/v1`): one bot that looks after the team.
//!
//! - It proposes changes to the team. Each one waits for the person's yes, every time. It never
//!   raises a bot's approval level, and never touches its own.
//! - It watches: when a bot's turn failed or a question waits long, it hears of it.
//! - It writes the daily brief at a set time from facts that Catbot gathers.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, RwLock};

use crew_port::{CrewLinks, JobRunPort};
use rusqlite::{OptionalExtension, params};
use serde::Serialize;
use serde::de::DeserializeOwned;
use sql_ledger::{LedgerError, SqlLedger, SqlMigration};
use turn_port::{ApprovalAskPort, DenyAll};
use uuid::Uuid;

mod changes;
mod tools;
mod watch;

pub use changes::{BotSettings, TeamAdminPort, TeamChange};
pub use watch::{Brief, Settings};

pub const CONTRACT: &str = "chief.staff/v1";
pub const ADMIN_CONTRACT: &str = "chief.team-admin/v1";
pub const SQL_BLOCK_ID: &str = "chief";

pub fn migrations() -> Vec<SqlMigration> {
    vec![SqlMigration {
        block_id: SQL_BLOCK_ID.into(),
        revision: 1,
        description: "chief settings, what happened, and team changes".into(),
        sql: "CREATE TABLE IF NOT EXISTS chief_state (
                  name TEXT PRIMARY KEY,
                  value_json TEXT NOT NULL
              );
              CREATE TABLE IF NOT EXISTS chief_log (
                  id INTEGER PRIMARY KEY AUTOINCREMENT,
                  at TEXT NOT NULL,
                  bot_id TEXT NOT NULL,
                  thread_id TEXT,
                  ok INTEGER NOT NULL,
                  text TEXT NOT NULL
              );
              CREATE TABLE IF NOT EXISTS chief_changes (
                  id TEXT PRIMARY KEY,
                  at TEXT NOT NULL,
                  title TEXT NOT NULL,
                  lines_json TEXT NOT NULL,
                  bot_id TEXT NOT NULL,
                  before_json TEXT NOT NULL,
                  after_json TEXT NOT NULL,
                  undone INTEGER NOT NULL DEFAULT 0
              );"
        .into(),
    }]
}

pub(crate) type SpendReader = Arc<dyn Fn() -> Option<String> + Send + Sync>;

pub(crate) struct Inner {
    pub(crate) ledger: Arc<Mutex<SqlLedger>>,
    pub(crate) links: CrewLinks,
    pub(crate) jobs: Arc<dyn JobRunPort>,
    pub(crate) admin: Arc<dyn TeamAdminPort>,
    asks: RwLock<Arc<dyn ApprovalAskPort>>,
    pub(crate) spend_reader: RwLock<Option<SpendReader>>,
    /// Questions to the person that are open now.
    pub(crate) waiting: Mutex<HashMap<Uuid, watch::Waiting>>,
}

#[derive(Clone)]
pub struct Chief {
    pub(crate) inner: Arc<Inner>,
}

impl Chief {
    /// Until `connect_asks`, every proposal is declined: there is nobody to say yes.
    pub fn new(ledger: Arc<Mutex<SqlLedger>>, links: CrewLinks, jobs: Arc<dyn JobRunPort>, admin: Arc<dyn TeamAdminPort>) -> Result<Self, LedgerError> {
        ledger.lock().unwrap().apply_migrations(&migrations())?;
        Ok(Self { inner: Arc::new(Inner { ledger, links, jobs, admin, asks: RwLock::new(Arc::new(DenyAll)), spend_reader: RwLock::new(None), waiting: Mutex::default() }) })
    }

    pub fn connect_spend_summary(&self, reader: SpendReader) {
        *self.inner.spend_reader.write().unwrap() = Some(reader);
    }

    pub fn connect_asks(&self, asks: Arc<dyn ApprovalAskPort>) {
        *self.inner.asks.write().unwrap() = asks;
    }

    pub(crate) fn asks(&self) -> Arc<dyn ApprovalAskPort> {
        self.inner.asks.read().unwrap().clone()
    }

    pub(crate) fn load<T: DeserializeOwned + Default>(&self, name: &str) -> T {
        let guard = self.inner.ledger.lock().unwrap();
        guard
            .connection()
            .query_row("SELECT value_json FROM chief_state WHERE name = ?1", params![name], |r| r.get::<_, String>(0))
            .optional()
            .ok()
            .flatten()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub(crate) fn keep(&self, name: &str, value: &impl Serialize) -> Result<(), String> {
        let text = serde_json::to_string(value).map_err(|e| e.to_string())?;
        self.inner
            .ledger
            .lock()
            .unwrap()
            .connection()
            .execute("INSERT OR REPLACE INTO chief_state (name, value_json) VALUES (?1, ?2)", params![name, text])
            .map(|_| ())
            .map_err(|e| format!("Catbot could not save it: {e}"))
    }

    /// The bot that is the Chief now.
    pub fn who(&self) -> Option<crew_port::BotCard> {
        self.inner.links.crew.bots().into_iter().find(|b| b.is_chief && !b.archived)
    }
}
