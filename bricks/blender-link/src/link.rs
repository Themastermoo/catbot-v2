//! The settings, and talking to the add-on.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use keys_port::KeyStorePort;
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sql_ledger::{SqlLedger, SqlMigration};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

use crate::addon;

const KEY: &str = "blender/bridge";
/// The longest answer read: a picture of the viewport is the largest.
const MOST_BYTES: u64 = 64 * 1024 * 1024;

pub fn migrations() -> Vec<SqlMigration> {
    vec![SqlMigration {
        block_id: "blender".into(),
        revision: 1,
        description: "create blender_settings".into(),
        sql: "CREATE TABLE blender_settings (id INTEGER PRIMARY KEY CHECK (id = 1), settings_json TEXT NOT NULL);".into(),
    }]
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Settings {
    pub enabled: bool,
    pub bot_ids: Vec<String>,
    pub port: u16,
    /// Blender's version folders the add-on is in.
    pub installed: Vec<PathBuf>,
    /// The add-on was there already, from another Catbot, and is shared with it.
    pub shared: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self { enabled: false, bot_ids: vec![], port: 9871, installed: vec![], shared: false }
    }
}

/// What to change; what is left out stays as it is.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct Change {
    pub enabled: Option<bool>,
    pub bot_ids: Option<Vec<String>>,
    pub port: Option<u16>,
}

pub struct Blender {
    ledger: Arc<Mutex<SqlLedger>>,
    keys: Arc<dyn KeyStorePort>,
    /// Where Blender's settings folders are.
    roots: Vec<PathBuf>,
    /// Catbot's own folder for renders and exports.
    pub(crate) dir: PathBuf,
}

impl Blender {
    pub fn new(ledger: Arc<Mutex<SqlLedger>>, keys: Arc<dyn KeyStorePort>, roots: Vec<PathBuf>, dir: PathBuf) -> Result<Self, sql_ledger::LedgerError> {
        ledger.lock().unwrap().apply_migrations(&migrations())?;
        Ok(Self { ledger, keys, roots, dir })
    }

    pub(crate) fn settings(&self) -> Settings {
        let guard = self.ledger.lock().unwrap();
        let row: Option<String> = guard.connection().query_row("SELECT settings_json FROM blender_settings", [], |r| r.get(0)).optional().ok().flatten();
        row.and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
    }

    fn save(&self, s: &Settings) -> Result<(), String> {
        let text = serde_json::to_string(s).map_err(|e| e.to_string())?;
        self.ledger.lock().unwrap().connection().execute("INSERT OR REPLACE INTO blender_settings (id, settings_json) VALUES (1, ?1)", params![text]).map(|_| ()).map_err(|e| format!("couldn't save it: {e}"))
    }

    pub(crate) fn has(&self, bot_id: &str) -> bool {
        let s = self.settings();
        s.enabled && !s.installed.is_empty() && s.bot_ids.iter().any(|b| b == bot_id)
    }

    // ---- The person's side ----

    /// Puts the add-on into Blender. The person turns it on there once.
    pub fn install(&self) -> Result<(), String> {
        let versions = addon::version_folders(&self.roots);
        if versions.is_empty() {
            return Err("Catbot can't find Blender's settings folder. Open Blender once (so it makes it), close it, and install again".into());
        }
        let mut s = self.settings();
        let key = match (self.keys.get(KEY)?, addon::there_already(&versions)) {
            (Some(key), _) if !s.installed.is_empty() => key,
            // Another Catbot's add-on: its key is taken on, so both go on working.
            (_, Some((port, key))) => {
                (s.port, s.shared) = (port, true);
                key
            }
            _ => format!("{}{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple()),
        };
        self.keys.set(KEY, &key)?;
        addon::install(&versions, s.port, &key)?;
        (s.installed, s.enabled) = (versions, true);
        self.save(&s)
    }

    /// Takes the add-on out again. One shared with another Catbot stays for that one.
    pub fn uninstall(&self) -> Result<(), String> {
        let mut s = self.settings();
        if !s.shared {
            addon::uninstall(&s.installed);
        }
        self.keys.remove(KEY)?;
        s = Settings { bot_ids: s.bot_ids, ..Settings::default() };
        self.save(&s)
    }

    pub fn change(&self, c: Change) -> Result<(), String> {
        let mut s = self.settings();
        s.enabled = c.enabled.unwrap_or(s.enabled);
        s.bot_ids = c.bot_ids.unwrap_or(s.bot_ids);
        if let Some(port) = c.port.filter(|p| *p != s.port) {
            if port < 1024 {
                return Err("a port from 1024 to 65535".into());
            }
            s.port = port;
            // The add-on reads its port from the file beside it.
            if let (false, Some(key)) = (s.installed.is_empty(), self.keys.get(KEY)?) {
                addon::install(&s.installed, port, &key)?;
            }
        }
        self.save(&s)
    }

    pub async fn view(&self) -> Value {
        let s = self.settings();
        let info = if s.installed.is_empty() { None } else { Some(self.ask("info", json!({}), Duration::from_secs(3)).await) };
        let open = info.as_ref().and_then(|i| i.as_ref().ok());
        json!({
            "enabled": s.enabled,
            "bot_ids": s.bot_ids,
            "port": s.port,
            "installed": s.installed,
            "found": addon::version_folders(&self.roots),
            "open": open.is_some(),
            "blender": open.map(|i| i["blender"].clone()),
            "file": open.map(|i| i["file"].clone()),
            "outdated": open.and_then(|i| i["bridge"].as_u64()).is_some_and(|v| v < addon::BRIDGE_VERSION),
            "problem": info.as_ref().and_then(|i| i.as_ref().err()),
            "folder": self.dir,
        })
    }

    // ---- Talking to the add-on ----

    /// Asks the add-on for `op`: its result, or what went wrong in words.
    pub(crate) async fn ask(&self, op: &str, args: Value, wait: Duration) -> Result<Value, String> {
        let s = self.settings();
        let key = self.keys.get(KEY)?.ok_or("the Blender add-on isn't installed yet (Settings, Blender)")?;
        let talk = async {
            let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", s.port)).await.map_err(|_| "Blender isn't open, or the Catbot Bridge add-on isn't turned on in it (Edit, Preferences, Add-ons, Catbot Bridge)")?;
            stream.write_all(format!("{}\n", json!({ "key": key, "op": op, "args": args })).as_bytes()).await.map_err(|e| format!("couldn't reach Blender: {e}"))?;
            let mut answer = String::new();
            BufReader::new(stream.take(MOST_BYTES)).read_line(&mut answer).await.map_err(|e| format!("Blender's answer didn't come: {e}"))?;
            serde_json::from_str::<Value>(&answer).map_err(|_| "Blender's answer didn't read (is something else using its port?)".to_string())
        };
        let reply = tokio::time::timeout(wait, talk).await.map_err(|_| format!("Blender didn't answer within {} seconds", wait.as_secs()))??;
        if reply["ok"] == true {
            return Ok(reply["result"].clone());
        }
        Err(match reply["error"].as_str().unwrap_or("it failed") {
            "wrong key" => "Blender's add-on has a different key from Catbot's: install it again in Settings, then turn the add-on off and on in Blender".into(),
            why => why.into(),
        })
    }
}
