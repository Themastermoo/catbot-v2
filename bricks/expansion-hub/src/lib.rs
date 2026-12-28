//! Expansion Manager Brick (`expansion.hub/v1`).
//!
//! Persists installed out-of-process expansions, enforces loopback-only endpoints, provisions
//! per-expansion shared secrets, and supervises start/stop/restart lifecycles.

use std::collections::HashMap;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};

use chrono::Utc;
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use sql_ledger::{SqlLedger, SqlMigration};
use thiserror::Error;
use uuid::Uuid;

pub const CONTRACT: &str = "expansion.hub/v1";
pub const SQL_BLOCK_ID: &str = "expansion_hub";

pub fn migrations() -> Vec<SqlMigration> {
    vec![SqlMigration {
        block_id: SQL_BLOCK_ID.into(),
        revision: 1,
        description: "create expansion_hub_entries table".into(),
        sql: "CREATE TABLE IF NOT EXISTS expansion_hub_entries (
                  id TEXT PRIMARY KEY,
                  name TEXT NOT NULL,
                  icon TEXT NOT NULL DEFAULT '🧩',
                  description TEXT NOT NULL DEFAULT '',
                  endpoint TEXT NOT NULL,
                  ui_path TEXT NOT NULL DEFAULT 'desk',
                  command TEXT NOT NULL DEFAULT '',
                  args_json TEXT NOT NULL DEFAULT '[]',
                  working_dir TEXT NOT NULL DEFAULT '',
                  auth_key TEXT NOT NULL DEFAULT '',
                  auto_start INTEGER NOT NULL DEFAULT 0,
                  enabled INTEGER NOT NULL DEFAULT 1,
                  created_at TEXT NOT NULL
              );"
            .into(),
    }]
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExpansionSpec {
    pub id: String,
    pub name: String,
    #[serde(default = "default_icon")]
    pub icon: String,
    #[serde(default)]
    pub description: String,
    pub endpoint: String,
    #[serde(default = "default_ui_path")]
    pub ui_path: String,
    #[serde(default)]
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub working_dir: String,
    #[serde(default)]
    pub auto_start: bool,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

fn default_icon() -> String {
    "🧩".into()
}
fn default_ui_path() -> String {
    "desk".into()
}
fn default_true() -> bool {
    true
}

/// Public expansion view (never exposes raw `auth_key`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExpansionInfo {
    pub id: String,
    pub name: String,
    pub icon: String,
    pub description: String,
    pub endpoint: String,
    pub ui_path: String,
    pub command: String,
    pub args: Vec<String>,
    pub working_dir: String,
    pub auto_start: bool,
    pub enabled: bool,
    pub has_key: bool,
    pub managed_running: bool,
    pub created_at: String,
}

#[derive(Debug, Clone)]
pub struct ExpansionResolved {
    pub id: String,
    pub endpoint: String,
    pub ui_path: String,
    pub auth_key: Option<String>,
}

#[derive(Debug, Error)]
pub enum ExpansionError {
    #[error("invalid expansion id '{0}': use lowercase letters, digits, '-' or '_'")]
    InvalidId(String),
    #[error("expansion endpoint must use http:// on loopback (127.0.0.1, localhost, [::1])")]
    NonLoopbackEndpoint,
    #[error("expansion '{0}' not found")]
    NotFound(String),
    #[error("expansion '{0}' has no launch command configured")]
    NoCommand(String),
    #[error("failed to launch expansion '{0}': {1}")]
    Spawn(String, String),
    #[error("database error: {0}")]
    Db(String),
}

pub fn is_valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 48
        && id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
}

pub fn is_loopback_http(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("http://") else {
        return false;
    };
    let host = rest.split('/').next().unwrap_or("");
    host.starts_with("127.0.0.1:")
        || host == "127.0.0.1"
        || host.starts_with("localhost:")
        || host == "localhost"
        || host.starts_with("[::1]:")
        || host == "[::1]"
}

pub struct SqliteExpansionHub {
    ledger: Arc<Mutex<SqlLedger>>,
    procs: Mutex<HashMap<String, Child>>,
}

impl SqliteExpansionHub {
    pub fn new(ledger: Arc<Mutex<SqlLedger>>) -> Result<Self, sql_ledger::LedgerError> {
        ledger.lock().unwrap().apply_migrations(&migrations())?;
        Ok(Self {
            ledger,
            procs: Mutex::new(HashMap::new()),
        })
    }

    pub fn register(
        &self,
        spec: ExpansionSpec,
        explicit_key: Option<String>,
    ) -> Result<ExpansionInfo, ExpansionError> {
        if !is_valid_id(&spec.id) {
            return Err(ExpansionError::InvalidId(spec.id));
        }
        let endpoint = spec.endpoint.trim().trim_end_matches('/').to_string();
        if !is_loopback_http(&endpoint) {
            return Err(ExpansionError::NonLoopbackEndpoint);
        }
        let existing_key: Option<String> = self
            .ledger
            .lock()
            .unwrap()
            .connection()
            .query_row(
                "SELECT auth_key FROM expansion_hub_entries WHERE id = ?1",
                params![spec.id],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| ExpansionError::Db(e.to_string()))?;

        let key = explicit_key
            .filter(|k| !k.trim().is_empty())
            .or_else(|| existing_key.filter(|k| !k.trim().is_empty()))
            .unwrap_or_else(|| format!("exp-{}-{}", Uuid::new_v4().simple(), Uuid::new_v4().simple()));

        let args_json =
            serde_json::to_string(&spec.args).map_err(|e| ExpansionError::Db(e.to_string()))?;
        let ui_path = spec.ui_path.trim().trim_start_matches('/').to_string();
        let ui_path = if ui_path.is_empty() { "desk".into() } else { ui_path };

        self.ledger
            .lock()
            .unwrap()
            .connection()
            .execute(
                "INSERT INTO expansion_hub_entries
                 (id, name, icon, description, endpoint, ui_path, command, args_json, working_dir, auth_key, auto_start, enabled, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)
                 ON CONFLICT(id) DO UPDATE SET
                   name = excluded.name,
                   icon = excluded.icon,
                   description = excluded.description,
                   endpoint = excluded.endpoint,
                   ui_path = excluded.ui_path,
                   command = excluded.command,
                   args_json = excluded.args_json,
                   working_dir = excluded.working_dir,
                   auth_key = excluded.auth_key,
                   auto_start = excluded.auto_start,
                   enabled = excluded.enabled",
                params![
                    spec.id,
                    spec.name.trim(),
                    if spec.icon.trim().is_empty() { "🧩" } else { spec.icon.trim() },
                    spec.description.trim(),
                    endpoint,
                    ui_path,
                    spec.command.trim(),
                    args_json,
                    spec.working_dir.trim(),
                    key,
                    i64::from(spec.auto_start),
                    i64::from(spec.enabled),
                    Utc::now().to_rfc3339(),
                ],
            )
            .map_err(|e| ExpansionError::Db(e.to_string()))?;

        self.get(&spec.id)
            .ok_or(ExpansionError::NotFound(spec.id))
    }

    pub fn list(&self) -> Vec<ExpansionInfo> {
        let mut procs = self.procs.lock().unwrap();
        // Reap exited processes cleanly.
        procs.retain(|_, child| matches!(child.try_wait(), Ok(None)));
        let running_ids: Vec<String> = procs.keys().cloned().collect();
        drop(procs);

        let guard = self.ledger.lock().unwrap();
        let Ok(mut stmt) = guard.connection().prepare(
            "SELECT id, name, icon, description, endpoint, ui_path, command, args_json, working_dir, auth_key, auto_start, enabled, created_at
             FROM expansion_hub_entries
             ORDER BY created_at ASC, id ASC",
        ) else {
            return Vec::new();
        };
        stmt.query_map([], |row| {
            let id: String = row.get(0)?;
            let args_json: String = row.get(7)?;
            let auth_key: String = row.get(9)?;
            let managed_running = running_ids.iter().any(|r| r == &id);
            Ok(ExpansionInfo {
                id,
                name: row.get(1)?,
                icon: row.get(2)?,
                description: row.get(3)?,
                endpoint: row.get(4)?,
                ui_path: row.get(5)?,
                command: row.get(6)?,
                args: serde_json::from_str(&args_json).unwrap_or_default(),
                working_dir: row.get(8)?,
                has_key: !auth_key.is_empty(),
                auto_start: row.get::<_, i64>(10)? != 0,
                enabled: row.get::<_, i64>(11)? != 0,
                managed_running,
                created_at: row.get(12)?,
            })
        })
        .map(|rows| rows.flatten().collect())
        .unwrap_or_default()
    }

    pub fn get(&self, id: &str) -> Option<ExpansionInfo> {
        self.list().into_iter().find(|e| e.id == id)
    }

    pub fn resolve(&self, id: &str) -> Option<ExpansionResolved> {
        let guard = self.ledger.lock().unwrap();
        guard
            .connection()
            .query_row(
                "SELECT id, endpoint, ui_path, auth_key FROM expansion_hub_entries WHERE id = ?1 AND enabled = 1",
                params![id],
                |row| {
                    let endpoint: String = row.get(1)?;
                    let auth_key: String = row.get(3)?;
                    Ok(ExpansionResolved {
                        id: row.get(0)?,
                        endpoint,
                        ui_path: row.get(2)?,
                        auth_key: (!auth_key.is_empty()).then_some(auth_key),
                    })
                },
            )
            .optional()
            .ok()
            .flatten()
            .filter(|r| is_loopback_http(&r.endpoint))
    }

    pub fn start(&self, id: &str) -> Result<ExpansionInfo, ExpansionError> {
        let row = {
            let guard = self.ledger.lock().unwrap();
            guard
                .connection()
                .query_row(
                    "SELECT command, args_json, working_dir, endpoint, auth_key FROM expansion_hub_entries WHERE id = ?1",
                    params![id],
                    |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, String>(2)?,
                            r.get::<_, String>(3)?,
                            r.get::<_, String>(4)?,
                        ))
                    },
                )
                .optional()
                .map_err(|e| ExpansionError::Db(e.to_string()))?
        };
        let Some((command, args_json, working_dir, endpoint, auth_key)) = row else {
            return Err(ExpansionError::NotFound(id.into()));
        };
        if command.trim().is_empty() {
            return Err(ExpansionError::NoCommand(id.into()));
        }

        let mut procs = self.procs.lock().unwrap();
        if let Some(child) = procs.get_mut(id)
            && matches!(child.try_wait(), Ok(None))
        {
            drop(procs);
            return self.get(id).ok_or_else(|| ExpansionError::NotFound(id.into()));
        }

        let args: Vec<String> = serde_json::from_str(&args_json).unwrap_or_default();
        let mut cmd = Command::new(command.trim());
        cmd.args(&args)
            .env("CATBOT_EXPANSION_ID", id)
            .env("CATBOT_EXPANSION_ENDPOINT", &endpoint)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        if !auth_key.is_empty() {
            cmd.env("CATBOT_EXPANSION_KEY", &auth_key);
        }
        if !working_dir.trim().is_empty() {
            cmd.current_dir(working_dir.trim());
        }
        let child = cmd
            .spawn()
            .map_err(|e| ExpansionError::Spawn(id.into(), e.to_string()))?;
        procs.insert(id.to_string(), child);
        drop(procs);
        self.get(id).ok_or_else(|| ExpansionError::NotFound(id.into()))
    }

    pub fn stop(&self, id: &str) -> Result<bool, ExpansionError> {
        let mut procs = self.procs.lock().unwrap();
        if let Some(mut child) = procs.remove(id) {
            let _ = child.kill();
            let _ = child.wait();
            return Ok(true);
        }
        Ok(false)
    }

    pub fn remove(&self, id: &str) -> Result<bool, ExpansionError> {
        let _ = self.stop(id);
        let n = self
            .ledger
            .lock()
            .unwrap()
            .connection()
            .execute("DELETE FROM expansion_hub_entries WHERE id = ?1", params![id])
            .map_err(|e| ExpansionError::Db(e.to_string()))?;
        Ok(n > 0)
    }

    pub fn stop_all(&self) {
        let mut procs = self.procs.lock().unwrap();
        for (_, mut child) in procs.drain() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl Drop for SqliteExpansionHub {
    fn drop(&mut self) {
        self.stop_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registers_resolves_and_enforces_loopback() {
        let ledger = Arc::new(Mutex::new(SqlLedger::open_in_memory().unwrap()));
        let hub = SqliteExpansionHub::new(ledger).unwrap();

        let bad = hub.register(
            ExpansionSpec {
                id: "cad".into(),
                name: "CAD Studio".into(),
                icon: "📐".into(),
                description: "3D CAD".into(),
                endpoint: "http://192.0.2.20:8800".into(),
                ui_path: "desk".into(),
                command: String::new(),
                args: vec![],
                working_dir: String::new(),
                auto_start: false,
                enabled: true,
            },
            None,
        );
        assert!(matches!(bad, Err(ExpansionError::NonLoopbackEndpoint)));

        let ok = hub
            .register(
                ExpansionSpec {
                    id: "cad-studio".into(),
                    name: "CAD Studio".into(),
                    icon: "📐".into(),
                    description: "Parametric CAD".into(),
                    endpoint: "http://127.0.0.1:8801/".into(),
                    ui_path: "/desk".into(),
                    command: String::new(),
                    args: vec![],
                    working_dir: String::new(),
                    auto_start: false,
                    enabled: true,
                },
                None,
            )
            .unwrap();
        assert!(ok.has_key);
        assert_eq!(ok.endpoint, "http://127.0.0.1:8801");
        assert_eq!(ok.ui_path, "desk");

        let resolved = hub.resolve("cad-studio").unwrap();
        assert!(resolved.auth_key.is_some());
        assert_eq!(hub.list().len(), 1);
        assert!(hub.remove("cad-studio").unwrap());
        assert!(hub.list().is_empty());
    }
}
