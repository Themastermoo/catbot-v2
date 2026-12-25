//! The drawers, the settings, and each picture from its start to the Asset Bus.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use chrono::{DateTime, Utc};
use rusqlite::{OptionalExtension, Row, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sql_ledger::{SqlLedger, SqlMigration};
use uuid::Uuid;

use crate::{Drawer, Drawn};

/// The longest a picture may take: a big model on this computer needs a while.
const PATIENCE: Duration = Duration::from_secs(90 * 60);
const MOST_PROMPT: usize = 8000;

pub fn migrations() -> Vec<SqlMigration> {
    vec![SqlMigration {
        block_id: "pictures".into(),
        revision: 1,
        description: "create pictures_settings and pictures_made".into(),
        sql: "CREATE TABLE pictures_settings (id INTEGER PRIMARY KEY CHECK (id = 1), settings_json TEXT NOT NULL);
              CREATE TABLE pictures_made (
                  picture_id TEXT PRIMARY KEY,
                  bot_id TEXT NOT NULL,
                  thread_id TEXT,
                  prompt TEXT NOT NULL,
                  drawer TEXT NOT NULL,
                  label TEXT NOT NULL,
                  state TEXT NOT NULL,
                  asset_id TEXT,
                  problem TEXT,
                  created_at TEXT NOT NULL
              );"
        .into(),
    }]
}

/// Puts a picture on the Asset Bus: its name, kind and bytes; its id.
pub type KeepPicture = Arc<dyn Fn(&str, &str, &[u8]) -> Result<Uuid, String> + Send + Sync>;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// A drawer's id, or "ask" to choose each time.
    pub drawer: String,
    /// The model each drawer uses, where the person chose another.
    pub models: BTreeMap<String, String>,
    /// Whether bots may ask to make pictures.
    pub bots: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self { drawer: "ask".into(), models: BTreeMap::new(), bots: true }
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct Change {
    pub drawer: Option<String>,
    pub models: Option<BTreeMap<String, String>>,
    pub bots: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Picture {
    pub picture_id: Uuid,
    pub bot_id: String,
    pub thread_id: Option<Uuid>,
    pub prompt: String,
    pub drawer: String,
    /// Who drew it, in words.
    pub label: String,
    /// drawing, done or failed.
    pub state: String,
    pub asset_id: Option<Uuid>,
    pub problem: Option<String>,
    pub created_at: DateTime<Utc>,
}

pub struct Pictures {
    ledger: Arc<Mutex<SqlLedger>>,
    drawers: RwLock<Vec<Arc<dyn Drawer>>>,
    keep: KeepPicture,
    /// Told of each picture as it starts and ends.
    tell: Arc<dyn Fn(&Picture) + Send + Sync>,
}

const COLUMNS: &str = "picture_id, bot_id, thread_id, prompt, drawer, label, state, asset_id, problem, created_at";

fn from_row(r: &Row) -> rusqlite::Result<Picture> {
    let id = |text: Option<String>| text.and_then(|t| Uuid::parse_str(&t).ok());
    Ok(Picture {
        picture_id: id(r.get(0)?).unwrap_or_default(),
        bot_id: r.get(1)?,
        thread_id: id(r.get(2)?),
        prompt: r.get(3)?,
        drawer: r.get(4)?,
        label: r.get(5)?,
        state: r.get(6)?,
        asset_id: id(r.get(7)?),
        problem: r.get(8)?,
        created_at: DateTime::parse_from_rfc3339(&r.get::<_, String>(9)?).map(|d| d.with_timezone(&Utc)).unwrap_or_default(),
    })
}

/// "a red barn at dusk" becomes "picture-a-red-barn-at-dusk.png".
fn file_name(prompt: &str, mime: &str) -> String {
    let words: String = prompt.chars().map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { ' ' }).collect();
    let slug = words.split_whitespace().take(6).map(|w| w.chars().take(20).collect::<String>()).collect::<Vec<_>>().join("-");
    let ext = match mime {
        "image/jpeg" => "jpg",
        "image/webp" => "webp",
        _ => "png",
    };
    format!("picture-{}.{ext}", if slug.is_empty() { "untitled" } else { &slug })
}

impl Pictures {
    pub fn new(ledger: Arc<Mutex<SqlLedger>>, keep: KeepPicture, tell: Arc<dyn Fn(&Picture) + Send + Sync>) -> Result<Self, sql_ledger::LedgerError> {
        {
            let mut guard = ledger.lock().unwrap();
            guard.apply_migrations(&migrations())?;
            // Catbot stopped while these were being drawn.
            guard.connection().execute("UPDATE pictures_made SET state = 'failed', problem = 'Catbot stopped while it was being drawn' WHERE state = 'drawing'", [])?;
        }
        Ok(Self { ledger, drawers: RwLock::default(), keep, tell })
    }

    /// Adds somebody who can draw. The order is the order the person sees.
    pub fn add_drawer(&self, drawer: Arc<dyn Drawer>) {
        self.drawers.write().unwrap().push(drawer);
    }

    pub fn settings(&self) -> Settings {
        let guard = self.ledger.lock().unwrap();
        let row: Option<String> = guard.connection().query_row("SELECT settings_json FROM pictures_settings", [], |r| r.get(0)).optional().ok().flatten();
        row.and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
    }

    /// Those who can draw now: each one's id and name.
    pub fn who(&self) -> Vec<(String, String)> {
        let models = self.settings().models;
        self.drawers.read().unwrap().iter().filter_map(|d| Some((d.id().to_string(), d.label(models.get(d.id()).map(String::as_str))?))).collect()
    }

    pub fn view(&self) -> Value {
        let who: Vec<Value> = self.who().into_iter().map(|(id, label)| json!({ "id": id, "label": label })).collect();
        json!({ "settings": self.settings(), "drawers": who })
    }

    pub fn change(&self, c: Change) -> Result<(), String> {
        let mut s = self.settings();
        if let Some(drawer) = c.drawer {
            if drawer != "ask" && !self.drawers.read().unwrap().iter().any(|d| d.id() == drawer) {
                return Err(format!("nobody called {drawer} can draw"));
            }
            s.drawer = drawer;
        }
        if let Some(mut models) = c.models {
            models.retain(|_, m| !m.trim().is_empty());
            s.models = models;
        }
        s.bots = c.bots.unwrap_or(s.bots);
        let text = serde_json::to_string(&s).map_err(|e| e.to_string())?;
        self.ledger
            .lock()
            .unwrap()
            .connection()
            .execute("INSERT OR REPLACE INTO pictures_settings (id, settings_json) VALUES (1, ?1)", params![text])
            .map(|_| ())
            .map_err(|e| format!("couldn't save it: {e}"))
    }

    pub fn list(&self) -> Result<Vec<Picture>, String> {
        let guard = self.ledger.lock().unwrap();
        let work = || {
            let mut stmt = guard.connection().prepare(&format!("SELECT {COLUMNS} FROM pictures_made ORDER BY created_at DESC LIMIT 50"))?;
            stmt.query_map([], from_row)?.collect::<rusqlite::Result<Vec<_>>>()
        };
        work().map_err(|e| format!("couldn't read the pictures: {e}"))
    }

    fn keep_row(&self, p: &Picture) -> Result<(), String> {
        let id = |u: Option<Uuid>| u.map(|u| u.to_string());
        self.ledger
            .lock()
            .unwrap()
            .connection()
            .execute(
                &format!("INSERT OR REPLACE INTO pictures_made ({COLUMNS}) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)"),
                params![p.picture_id.to_string(), p.bot_id, id(p.thread_id), p.prompt, p.drawer, p.label, p.state, id(p.asset_id), p.problem, p.created_at.to_rfc3339()],
            )
            .map_err(|e| format!("couldn't save the picture: {e}"))?;
        (self.tell)(p);
        Ok(())
    }

    /// Starts drawing. The person already said yes. It goes on by itself; wait for the handle to
    /// have the finished picture.
    pub fn start(self: &Arc<Self>, bot_id: &str, thread_id: Option<Uuid>, prompt: &str, drawer: Option<&str>) -> Result<(Picture, tokio::task::JoinHandle<Picture>), String> {
        let prompt = prompt.trim();
        if prompt.is_empty() || prompt.chars().count() > MOST_PROMPT {
            return Err("what should the picture show?".into());
        }
        let settings = self.settings();
        let id = drawer.map(str::to_string).unwrap_or(settings.drawer);
        if id == "ask" {
            return Err("who should draw it?".into());
        }
        let label = self.who().into_iter().find(|(d, _)| *d == id).map(|(_, l)| l).ok_or("that one can't draw right now")?;
        let by = self.drawers.read().unwrap().iter().find(|d| d.id() == id).cloned().ok_or("that one can't draw right now")?;
        let started = Picture { picture_id: Uuid::new_v4(), bot_id: bot_id.into(), thread_id, prompt: prompt.into(), drawer: id.clone(), label, state: "drawing".into(), asset_id: None, problem: None, created_at: Utc::now() };
        self.keep_row(&started)?;
        let (me, mut p, model) = (Arc::clone(self), started.clone(), settings.models.get(&id).cloned());
        let work = tokio::spawn(async move {
            let drawn = tokio::time::timeout(PATIENCE, by.draw(&p.bot_id, model.as_deref(), &p.prompt)).await.unwrap_or_else(|_| Err("it took too long".into()));
            let kept = drawn.and_then(|d| match d {
                Drawn::Kept(id) => Ok(id),
                Drawn::Bytes { mime, bytes } => (me.keep)(&file_name(&p.prompt, &mime), &mime, &bytes),
            });
            match kept {
                Ok(id) => (p.state, p.asset_id) = ("done".into(), Some(id)),
                Err(why) => (p.state, p.problem) = ("failed".into(), Some(why)),
            }
            let _ = me.keep_row(&p);
            p
        });
        Ok((started, work))
    }
}

#[cfg(test)]
mod tests {
    use super::file_name;

    #[test]
    fn a_picture_is_named_after_its_words() {
        assert_eq!(file_name("A red barn, at dusk; with / a fox", "image/jpeg"), "picture-a-red-barn-at-dusk-with.jpg");
        assert_eq!(file_name("狐", "image/png"), "picture-untitled.png");
    }
}
