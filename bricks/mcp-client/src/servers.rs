//! Which apps there are, how each is reached, its tools and the bots chosen for it.
//!
//! The table holds names only: header and variable values stay in the key store, as
//! `mcp/<server>/header/<name>` and `mcp/<server>/env/<name>`.

use std::sync::{Arc, Mutex};

use chrono::{DateTime, Utc};
use keys_port::{KeyStorePort, ends, is_masked};
use rusqlite::{Row, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sql_ledger::{SqlLedger, SqlMigration};

use crate::link::Reach;

pub const SQL_BLOCK_ID: &str = "mcp";

pub fn migrations() -> Vec<SqlMigration> {
    vec![
        SqlMigration {
            block_id: SQL_BLOCK_ID.into(),
            revision: 1,
            description: "take over mcp_servers from app-connectors, as it made it".into(),
            // The same table app-connectors' first revision makes, so either may run first.
            sql: "CREATE TABLE IF NOT EXISTS mcp_servers (
                      server_id TEXT PRIMARY KEY,
                      name TEXT NOT NULL,
                      transport TEXT NOT NULL,
                      target TEXT NOT NULL,
                      args_json TEXT NOT NULL DEFAULT '[]',
                      env_vars_json TEXT NOT NULL DEFAULT '[]',
                      enabled INTEGER NOT NULL DEFAULT 1,
                      tools_json TEXT NOT NULL DEFAULT '[]',
                      updated_at TEXT NOT NULL
                  );"
            .into(),
        },
        SqlMigration {
            block_id: SQL_BLOCK_ID.into(),
            revision: 2,
            description: "header names, chosen bots, and how the last try went".into(),
            sql: "ALTER TABLE mcp_servers ADD COLUMN header_names_json TEXT NOT NULL DEFAULT '[]';
                  ALTER TABLE mcp_servers ADD COLUMN bots_json TEXT NOT NULL DEFAULT '[]';
                  ALTER TABLE mcp_servers ADD COLUMN problem TEXT;
                  ALTER TABLE mcp_servers ADD COLUMN tested_at TEXT;"
                .into(),
        },
    ]
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Transport {
    Stdio,
    Http,
}

/// One of a server's tools, as it described it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolSpec {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub input_schema: Value,
    /// The server says it only reads.
    #[serde(default)]
    pub read_only: bool,
}

/// A header or variable. On its way to a page the value is masked.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pair {
    pub name: String,
    #[serde(default)]
    pub value: String,
}

/// A connected app as a page sees it: no key in it is whole.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ServerRecord {
    pub server_id: String,
    pub name: String,
    pub transport: Transport,
    /// The program, or the link.
    pub target: String,
    pub args: Vec<String>,
    pub env_vars: Vec<String>,
    pub env: Vec<Pair>,
    pub headers: Vec<Pair>,
    pub enabled: bool,
    pub tools: Vec<ToolSpec>,
    pub bot_ids: Vec<String>,
    /// Why the last try failed, in words.
    pub problem: Option<String>,
    pub tested_at: Option<DateTime<Utc>>,
    pub updated_at: DateTime<Utc>,
}

/// What to change; what is left out stays as it is.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct ServerChange {
    pub name: Option<String>,
    pub transport: Option<Transport>,
    pub target: Option<String>,
    pub args: Option<Vec<String>>,
    /// Variables taken from Catbot's own environment by name, or filled from `env`.
    pub env_vars: Option<Vec<String>>,
    pub env: Option<Vec<Pair>>,
    pub headers: Option<Vec<Pair>>,
    pub enabled: Option<bool>,
    pub bot_ids: Option<Vec<String>>,
}

pub struct Servers {
    ledger: Arc<Mutex<SqlLedger>>,
    keys: Arc<dyn KeyStorePort>,
}

const COLUMNS: &str = "server_id, name, transport, target, args_json, env_vars_json, header_names_json, enabled, tools_json, bots_json, problem, tested_at, updated_at";

fn list_of<T: serde::de::DeserializeOwned>(text: String) -> Vec<T> {
    serde_json::from_str(&text).unwrap_or_default()
}

fn when(text: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(text).ok().map(|d| d.with_timezone(&Utc))
}

fn bare(names: Vec<String>) -> Vec<Pair> {
    names.into_iter().map(|name| Pair { name, value: String::new() }).collect()
}

fn from_row(r: &Row) -> rusqlite::Result<ServerRecord> {
    let env_vars: Vec<String> = list_of(r.get(5)?);
    Ok(ServerRecord {
        server_id: r.get(0)?,
        name: r.get(1)?,
        transport: if r.get::<_, String>(2)? == "http" { Transport::Http } else { Transport::Stdio },
        target: r.get(3)?,
        args: list_of(r.get(4)?),
        env: bare(env_vars.clone()),
        env_vars,
        headers: bare(list_of(r.get(6)?)),
        enabled: r.get::<_, i64>(7)? != 0,
        tools: list_of(r.get(8)?),
        bot_ids: list_of(r.get(9)?),
        problem: r.get(10)?,
        tested_at: r.get::<_, Option<String>>(11)?.as_deref().and_then(when),
        updated_at: when(&r.get::<_, String>(12)?).unwrap_or_default(),
    })
}

/// Which server a link leads to, so a key saved for one is never sent to another.
fn origin(link: &str) -> Option<String> {
    reqwest::Url::parse(link).ok().map(|u| u.origin().ascii_serialization())
}

fn good_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= 100 && name.chars().all(|c| c.is_ascii_graphic() && !matches!(c, ':' | '='))
}

impl Servers {
    pub fn new(ledger: Arc<Mutex<SqlLedger>>, keys: Arc<dyn KeyStorePort>) -> Result<Self, sql_ledger::LedgerError> {
        ledger.lock().unwrap().apply_migrations(&migrations())?;
        Ok(Self { ledger, keys })
    }

    fn rows(&self) -> Result<Vec<ServerRecord>, String> {
        let guard = self.ledger.lock().unwrap();
        let work = || {
            let mut stmt = guard.connection().prepare(&format!("SELECT {COLUMNS} FROM mcp_servers ORDER BY name COLLATE NOCASE, server_id"))?;
            stmt.query_map([], from_row)?.collect::<rusqlite::Result<Vec<_>>>()
        };
        work().map_err(|e| format!("couldn't read the connected apps: {e}"))
    }

    fn key(server: &str, kind: &str, name: &str) -> String {
        format!("mcp/{server}/{kind}/{name}")
    }

    /// Every app, its keys masked.
    pub fn list(&self) -> Result<Vec<ServerRecord>, String> {
        let mut all = self.rows()?;
        for s in &mut all {
            for (kind, pairs) in [("env", &mut s.env), ("header", &mut s.headers)] {
                for p in pairs {
                    p.value = self.keys.get(&Self::key(&s.server_id, kind, &p.name))?.map(|v| ends(&v)).unwrap_or_default();
                }
            }
        }
        Ok(all)
    }

    pub fn get(&self, id: &str) -> Result<ServerRecord, String> {
        self.list()?.into_iter().find(|s| s.server_id == id).ok_or_else(|| "there's no such app".into())
    }

    /// The apps switched on for a bot, without asking the key store.
    pub(crate) fn of_bot(&self, bot_id: &str) -> Vec<ServerRecord> {
        let mut mine = self.rows().unwrap_or_default();
        mine.retain(|s| s.enabled && s.bot_ids.iter().any(|b| b == bot_id));
        mine
    }

    /// How to reach a server, keys and all. Stays inside this brick.
    pub(crate) fn reach(&self, s: &ServerRecord) -> Result<Reach, String> {
        let filled = |kind: &str, name: &str| self.keys.get(&Self::key(&s.server_id, kind, name));
        if s.transport == Transport::Http {
            let mut headers = Vec::new();
            for p in &s.headers {
                let value = filled("header", &p.name)?.ok_or_else(|| format!("the value of its {} header is missing; enter it again", p.name))?;
                headers.push((p.name.clone(), value));
            }
            return Ok(Reach::Http { url: s.target.clone(), headers });
        }
        let mut env = Vec::new();
        for name in &s.env_vars {
            // A variable without a saved value is one the person set for Catbot itself.
            if let Some(value) = filled("env", name)?.or_else(|| std::env::var(name).ok()) {
                env.push((name.clone(), value));
            }
        }
        Ok(Reach::Command { program: s.target.clone(), args: s.args.clone(), env })
    }

    /// Adds an app, or changes one.
    pub fn save(&self, id: &str, change: ServerChange) -> Result<ServerRecord, String> {
        if id.is_empty() || id.len() > 64 || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
            return Err("an app's id has letters, digits, - and _ only".into());
        }
        let all = self.rows()?;
        let before = all.iter().find(|s| s.server_id == id).cloned();
        let mut s = before.clone().unwrap_or_else(|| ServerRecord {
            server_id: id.into(),
            name: id.into(),
            transport: Transport::Http,
            target: String::new(),
            args: vec![],
            env_vars: vec![],
            env: vec![],
            headers: vec![],
            enabled: true,
            tools: vec![],
            bot_ids: vec![],
            problem: None,
            tested_at: None,
            updated_at: Utc::now(),
        });
        if let Some(name) = change.name.map(|n| n.trim().to_string()).filter(|n| !n.is_empty()) {
            if name.chars().count() > 40 {
                return Err("a name of at most 40 characters".into());
            }
            s.name = name;
        }
        if all.iter().any(|o| o.server_id != id && crate::provider::slug(&o.name) == crate::provider::slug(&s.name)) {
            return Err("there's an app by that name already".into());
        }
        s.transport = change.transport.unwrap_or(s.transport);
        s.target = change.target.map(|t| t.trim().to_string()).unwrap_or(s.target);
        s.args = change.args.unwrap_or(s.args);
        s.enabled = change.enabled.unwrap_or(s.enabled);
        s.bot_ids = change.bot_ids.unwrap_or(s.bot_ids);
        if s.target.is_empty() {
            return Err(if s.transport == Transport::Http { "its link, starting https://" } else { "the command that runs it" }.into());
        }
        if s.transport == Transport::Http && !matches!(reqwest::Url::parse(&s.target), Ok(u) if matches!(u.scheme(), "http" | "https") && u.has_host()) {
            return Err("its link, starting https://".into());
        }

        // Values to save, and names whose saved values go.
        let moved = before.as_ref().is_some_and(|b| b.transport != s.transport || if s.transport == Transport::Http { origin(&b.target) != origin(&s.target) } else { b.target != s.target });
        let mut fresh = Vec::new();
        let env_rows = match (change.env, change.env_vars) {
            (Some(rows), _) => Some(rows),
            (None, Some(names)) => Some(names.into_iter().map(|name| Pair { name, value: "••••".into() }).collect()),
            (None, None) => None,
        };
        for (kind, rows, held) in [("env", env_rows, &mut s.env), ("header", change.headers, &mut s.headers)] {
            let rows = rows.unwrap_or_else(|| held.iter().map(|p| Pair { name: p.name.clone(), value: "••••".into() }).collect());
            let mut names = Vec::new();
            for row in rows {
                let name = row.name.trim().to_string();
                if name.is_empty() {
                    continue;
                }
                if !good_name(&name) {
                    return Err(format!("{name:?} isn't a name a header or variable can have (its value goes in its own box)"));
                }
                if is_masked(&row.value) {
                    let kept = self.keys.get(&Self::key(id, kind, &name))?.is_some();
                    if moved && kept {
                        return Err(format!("this app is reached another way now: enter the value of {name} again"));
                    }
                } else if row.value.is_empty() && kind == "header" {
                    return Err(format!("the {name} header needs a value"));
                } else if row.value.chars().any(|c| c.is_control()) {
                    return Err(format!("the value of {name} has a line break in it"));
                } else if !row.value.is_empty() {
                    fresh.push((Self::key(id, kind, &name), row.value));
                }
                names.push(Pair { name, value: String::new() });
            }
            for gone in held.iter().filter(|p| !names.iter().any(|n| n.name == p.name)) {
                self.keys.remove(&Self::key(id, kind, &gone.name))?;
            }
            *held = names;
        }
        for (key, value) in fresh {
            self.keys.set(&key, &value)?;
        }

        let names = |pairs: &[Pair]| serde_json::to_string(&pairs.iter().map(|p| &p.name).collect::<Vec<_>>()).unwrap_or_default();
        self.ledger
            .lock()
            .unwrap()
            .connection()
            .execute(
                "INSERT INTO mcp_servers (server_id, name, transport, target, args_json, env_vars_json, header_names_json, enabled, bots_json, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
                 ON CONFLICT(server_id) DO UPDATE SET name = ?2, transport = ?3, target = ?4, args_json = ?5, env_vars_json = ?6,
                     header_names_json = ?7, enabled = ?8, bots_json = ?9, updated_at = ?10",
                params![
                    s.server_id,
                    s.name,
                    if s.transport == Transport::Http { "http" } else { "stdio" },
                    s.target,
                    serde_json::to_string(&s.args).unwrap_or_default(),
                    names(&s.env),
                    names(&s.headers),
                    s.enabled,
                    serde_json::to_string(&s.bot_ids).unwrap_or_default(),
                    Utc::now().to_rfc3339(),
                ],
            )
            .map_err(|e| format!("couldn't save the app: {e}"))?;
        self.get(id)
    }

    /// Notes what a try found: its tools, or why it failed. A failure keeps the tools known before.
    pub(crate) fn note(&self, id: &str, found: &Result<Vec<ToolSpec>, String>) -> Result<(), String> {
        let (tools, problem) = match found {
            Ok(tools) => (serde_json::to_string(tools).ok(), None),
            Err(why) => (None, Some(why)),
        };
        self.ledger
            .lock()
            .unwrap()
            .connection()
            .execute(
                "UPDATE mcp_servers SET tools_json = COALESCE(?2, tools_json), problem = ?3, tested_at = ?4 WHERE server_id = ?1",
                params![id, tools, problem, Utc::now().to_rfc3339()],
            )
            .map(|_| ())
            .map_err(|e| format!("couldn't save what the app offers: {e}"))
    }

    /// Removes an app and its keys.
    pub fn remove(&self, id: &str) -> Result<(), String> {
        let s = self.rows()?.into_iter().find(|s| s.server_id == id).ok_or("there's no such app")?;
        for (kind, pairs) in [("env", &s.env), ("header", &s.headers)] {
            for p in pairs {
                self.keys.remove(&Self::key(id, kind, &p.name))?;
            }
        }
        self.ledger.lock().unwrap().connection().execute("DELETE FROM mcp_servers WHERE server_id = ?1", params![id]).map(|_| ()).map_err(|e| e.to_string())
    }
}
