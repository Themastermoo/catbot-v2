//! Desktop Pets Brick (`desktop.pets/v1`).
//!
//! Stores which bots are enabled as walking desktop pets and the overlay preferences.

use std::sync::{Arc, Mutex};

use chrono::Utc;
use rusqlite::params;
use serde::{Deserialize, Serialize};
use sql_ledger::{SqlLedger, SqlMigration};
use thiserror::Error;

pub const CONTRACT: &str = "desktop.pets/v1";
pub const SQL_BLOCK_ID: &str = "desktop_pets";

pub fn migrations() -> Vec<SqlMigration> {
    vec![SqlMigration {
        block_id: SQL_BLOCK_ID.into(),
        revision: 1,
        description: "create desktop_pets_entries and desktop_pets_prefs tables".into(),
        sql: "CREATE TABLE IF NOT EXISTS desktop_pets_entries (
                  bot_id TEXT PRIMARY KEY,
                  sort_order INTEGER NOT NULL DEFAULT 0,
                  scale REAL NOT NULL DEFAULT 1.0,
                  created_at TEXT NOT NULL
              );
              CREATE TABLE IF NOT EXISTS desktop_pets_prefs (
                  key TEXT PRIMARY KEY,
                  value TEXT NOT NULL
              );"
            .into(),
    }]
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PetEntry {
    pub bot_id: String,
    pub sort_order: i64,
    pub scale: f64,
    pub created_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PetPrefs {
    pub show_when_closed: bool,
    pub show_status_bubbles: bool,
    pub tutorial_seen: bool,
}

impl Default for PetPrefs {
    fn default() -> Self {
        Self {
            show_when_closed: true,
            show_status_bubbles: true,
            tutorial_seen: false,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PetPrefsPatch {
    pub show_when_closed: Option<bool>,
    pub show_status_bubbles: Option<bool>,
    pub tutorial_seen: Option<bool>,
}

#[derive(Debug, Error)]
pub enum DesktopPetsError {
    #[error("database error: {0}")]
    Db(String),
}

pub struct SqliteDesktopPets {
    ledger: Arc<Mutex<SqlLedger>>,
}

impl SqliteDesktopPets {
    pub fn new(ledger: Arc<Mutex<SqlLedger>>) -> Result<Self, sql_ledger::LedgerError> {
        ledger.lock().unwrap().apply_migrations(&migrations())?;
        Ok(Self { ledger })
    }

    pub fn list(&self) -> Vec<PetEntry> {
        let guard = self.ledger.lock().unwrap();
        let Ok(mut stmt) = guard.connection().prepare(
            "SELECT bot_id, sort_order, scale, created_at
             FROM desktop_pets_entries
             ORDER BY sort_order ASC, created_at ASC",
        ) else {
            return Vec::new();
        };
        stmt.query_map([], |row| {
            Ok(PetEntry {
                bot_id: row.get(0)?,
                sort_order: row.get(1)?,
                scale: row.get(2)?,
                created_at: row.get(3)?,
            })
        })
        .map(|rows| rows.flatten().collect())
        .unwrap_or_default()
    }

    pub fn is_pet(&self, bot_id: &str) -> bool {
        let guard = self.ledger.lock().unwrap();
        guard
            .connection()
            .query_row(
                "SELECT 1 FROM desktop_pets_entries WHERE bot_id = ?1",
                params![bot_id],
                |_| Ok(true),
            )
            .unwrap_or(false)
    }

    pub fn set_pet(&self, bot_id: &str, enabled: bool) -> Result<(), DesktopPetsError> {
        let guard = self.ledger.lock().unwrap();
        let conn = guard.connection();
        if enabled {
            let next_order: i64 = conn
                .query_row(
                    "SELECT COALESCE(MAX(sort_order), -1) + 1 FROM desktop_pets_entries",
                    [],
                    |r| r.get(0),
                )
                .unwrap_or(0);
            conn.execute(
                "INSERT INTO desktop_pets_entries (bot_id, sort_order, scale, created_at)
                 VALUES (?1, ?2, 1.0, ?3)
                 ON CONFLICT(bot_id) DO NOTHING",
                params![bot_id, next_order, Utc::now().to_rfc3339()],
            )
            .map_err(|e| DesktopPetsError::Db(e.to_string()))?;
        } else {
            conn.execute(
                "DELETE FROM desktop_pets_entries WHERE bot_id = ?1",
                params![bot_id],
            )
            .map_err(|e| DesktopPetsError::Db(e.to_string()))?;
        }
        Ok(())
    }

    pub fn prefs(&self) -> PetPrefs {
        let guard = self.ledger.lock().unwrap();
        let mut p = PetPrefs::default();
        let Ok(mut stmt) = guard
            .connection()
            .prepare("SELECT key, value FROM desktop_pets_prefs")
        else {
            return p;
        };
        let rows = stmt
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
            .ok();
        if let Some(rows) = rows {
            for (k, v) in rows.flatten() {
                let b = v == "true" || v == "1";
                match k.as_str() {
                    "show_when_closed" => p.show_when_closed = b,
                    "show_status_bubbles" => p.show_status_bubbles = b,
                    "tutorial_seen" => p.tutorial_seen = b,
                    _ => {}
                }
            }
        }
        p
    }

    pub fn update_prefs(&self, patch: PetPrefsPatch) -> Result<PetPrefs, DesktopPetsError> {
        let guard = self.ledger.lock().unwrap();
        let conn = guard.connection();
        let put = |k: &str, v: bool| -> Result<(), DesktopPetsError> {
            conn.execute(
                "INSERT INTO desktop_pets_prefs (key, value) VALUES (?1, ?2)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                params![k, if v { "true" } else { "false" }],
            )
            .map_err(|e| DesktopPetsError::Db(e.to_string()))?;
            Ok(())
        };
        if let Some(v) = patch.show_when_closed {
            put("show_when_closed", v)?;
        }
        if let Some(v) = patch.show_status_bubbles {
            put("show_status_bubbles", v)?;
        }
        if let Some(v) = patch.tutorial_seen {
            put("tutorial_seen", v)?;
        }
        drop(guard);
        Ok(self.prefs())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toggles_pets_and_persists_prefs() {
        let ledger = Arc::new(Mutex::new(SqlLedger::open_in_memory().unwrap()));
        let pets = SqliteDesktopPets::new(ledger).unwrap();
        assert!(pets.list().is_empty());
        assert!(pets.prefs().show_when_closed);

        pets.set_pet("moxie", true).unwrap();
        pets.set_pet("erestor", true).unwrap();
        assert!(pets.is_pet("moxie"));
        assert_eq!(pets.list().len(), 2);
        assert_eq!(pets.list()[0].bot_id, "moxie");

        pets.set_pet("moxie", false).unwrap();
        assert!(!pets.is_pet("moxie"));
        assert_eq!(pets.list().len(), 1);

        let updated = pets
            .update_prefs(PetPrefsPatch {
                show_when_closed: Some(false),
                show_status_bubbles: None,
                tutorial_seen: Some(true),
            })
            .unwrap();
        assert!(!updated.show_when_closed);
        assert!(updated.show_status_bubbles);
        assert!(updated.tutorial_seen);
    }
}
