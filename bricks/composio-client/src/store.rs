//! Which apps are connected and the bots chosen for each. The key itself is in the key store.

use std::sync::{Arc, Mutex};

use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use sql_ledger::{SqlLedger, SqlMigration};

pub fn migrations() -> Vec<SqlMigration> {
    vec![SqlMigration {
        block_id: "composio".into(),
        revision: 1,
        description: "create composio_account and composio_apps".into(),
        sql: "CREATE TABLE composio_account (
                  id INTEGER PRIMARY KEY CHECK (id = 1),
                  user_id TEXT NOT NULL,
                  session_id TEXT NOT NULL DEFAULT ''
              );
              CREATE TABLE composio_apps (
                  toolkit TEXT PRIMARY KEY,
                  name TEXT NOT NULL,
                  bots_json TEXT NOT NULL DEFAULT '[]'
              );"
        .into(),
    }]
}

/// An app connected through Composio, and the bots that get it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComposioApp {
    /// Composio's own name for it: "gmail", "googlecalendar".
    pub toolkit: String,
    pub name: String,
    pub bot_ids: Vec<String>,
}

pub(crate) struct Store(pub Arc<Mutex<SqlLedger>>);

impl Store {
    fn run(&self, sql: &str, values: impl rusqlite::Params) -> Result<(), String> {
        self.0.lock().unwrap().connection().execute(sql, values).map(|_| ()).map_err(|e| format!("couldn't save: {e}"))
    }

    /// Catbot's user in the Composio project, and its session.
    pub fn account(&self) -> Option<(String, String)> {
        let guard = self.0.lock().unwrap();
        guard.connection().query_row("SELECT user_id, session_id FROM composio_account", [], |r| Ok((r.get(0)?, r.get(1)?))).optional().ok().flatten()
    }

    pub fn set_account(&self, user: &str, session: &str) -> Result<(), String> {
        self.run("INSERT OR REPLACE INTO composio_account (id, user_id, session_id) VALUES (1, ?1, ?2)", params![user, session])
    }

    pub fn apps(&self) -> Vec<ComposioApp> {
        let guard = self.0.lock().unwrap();
        let read = || {
            let mut stmt = guard.connection().prepare("SELECT toolkit, name, bots_json FROM composio_apps ORDER BY name COLLATE NOCASE")?;
            stmt.query_map([], |r| {
                Ok(ComposioApp { toolkit: r.get(0)?, name: r.get(1)?, bot_ids: serde_json::from_str(&r.get::<_, String>(2)?).unwrap_or_default() })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()
        };
        read().unwrap_or_default()
    }

    pub fn add(&self, toolkit: &str, name: &str) -> Result<(), String> {
        self.run("INSERT OR IGNORE INTO composio_apps (toolkit, name) VALUES (?1, ?2)", params![toolkit, name])
    }

    pub fn set_bots(&self, toolkit: &str, bots: &[String]) -> Result<(), String> {
        self.run("UPDATE composio_apps SET bots_json = ?2 WHERE toolkit = ?1", params![toolkit, serde_json::to_string(bots).unwrap_or_default()])
    }

    pub fn remove(&self, toolkit: &str) -> Result<(), String> {
        self.run("DELETE FROM composio_apps WHERE toolkit = ?1", params![toolkit])
    }
}
