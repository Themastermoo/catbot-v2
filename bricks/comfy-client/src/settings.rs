//! What the person set for ComfyUI, kept as one row.

use std::sync::{Arc, Mutex};

use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use sql_ledger::{SqlLedger, SqlMigration};

pub const DEFAULT_URL: &str = "http://127.0.0.1:8188";

pub fn migrations() -> Vec<SqlMigration> {
    vec![SqlMigration {
        block_id: "comfy".into(),
        revision: 1,
        description: "create comfy_settings".into(),
        sql: "CREATE TABLE comfy_settings (id INTEGER PRIMARY KEY CHECK (id = 1), settings_json TEXT NOT NULL);".into(),
    }]
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub enabled: bool,
    pub url: String,
    /// The bots that may use it, or every bot.
    pub bot_ids: Vec<String>,
    pub all_bots: bool,
    /// The saved workflow that draws a picture, and the "node.input" its description goes in
    /// (empty: the first prompt that isn't a negative one).
    pub image_workflow: String,
    pub image_prompt: String,
    /// Folders the person added beside those Catbot finds, and the one it starts (empty: the first).
    pub installs: Vec<String>,
    pub install: String,
    /// The graphics card a run asks for (empty: the largest) and how much of its memory.
    pub gpu_id: String,
    pub vram_mb: u64,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            enabled: true,
            url: DEFAULT_URL.into(),
            bot_ids: vec![],
            all_bots: true,
            image_workflow: String::new(),
            image_prompt: String::new(),
            installs: vec![],
            install: String::new(),
            gpu_id: String::new(),
            vram_mb: 8192,
        }
    }
}

/// What to change; what is left out stays as it is.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct Change {
    pub enabled: Option<bool>,
    pub url: Option<String>,
    pub bot_ids: Option<Vec<String>>,
    pub all_bots: Option<bool>,
    pub image_workflow: Option<String>,
    pub image_prompt: Option<String>,
    pub add_install: Option<String>,
    pub remove_install: Option<String>,
    pub install: Option<String>,
    pub gpu_id: Option<String>,
    pub vram_mb: Option<u64>,
}

pub(crate) struct Store(pub Arc<Mutex<SqlLedger>>);

impl Store {
    pub fn load(&self) -> Settings {
        let guard = self.0.lock().unwrap();
        let row: Option<String> = guard.connection().query_row("SELECT settings_json FROM comfy_settings", [], |r| r.get(0)).optional().ok().flatten();
        row.and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
    }

    pub fn save(&self, s: &Settings) -> Result<(), String> {
        let text = serde_json::to_string(s).map_err(|e| e.to_string())?;
        self.0
            .lock()
            .unwrap()
            .connection()
            .execute("INSERT OR REPLACE INTO comfy_settings (id, settings_json) VALUES (1, ?1)", params![text])
            .map(|_| ())
            .map_err(|e| format!("couldn't save ComfyUI's settings: {e}"))
    }
}
