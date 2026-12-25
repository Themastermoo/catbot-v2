//! Shared SQLite WAL migration ledger (`sql.pool/v1`, `sql.migrate/v1`).
//!
//! Each brick owns its own SQL schema revisions, tracked independently by `(block_id, revision)`
//! with immutable SHA-256 checksums. Before applying new migrations to a file-backed database,
//! `SqlLedger` writes a hot backup copy using SQLite's online backup API.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::Duration;

use chrono::Utc;
use rusqlite::{Connection, OptionalExtension, backup::Backup, params};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use thiserror::Error;

pub const CONTRACT: &str = "sql.pool/v1";
pub const MIGRATE_CONTRACT: &str = "sql.migrate/v1";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SqlMigration {
    pub block_id: String,
    pub revision: u32,
    pub description: String,
    pub sql: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppliedRevision {
    pub block_id: String,
    pub revision: u32,
    pub checksum: String,
    pub description: String,
    pub applied_at: String,
}

#[derive(Debug, Error)]
pub enum LedgerError {
    #[error("sqlite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("invalid block_id '{0}': must be 1..=64 ASCII lowercase, digits, '-' or '_'")]
    InvalidBlockId(String),
    #[error("migrations for block '{block_id}' are not strictly increasing at revision {revision}")]
    NonMonotonicRevision { block_id: String, revision: u32 },
    #[error("migration checksum mismatch for '{block_id}' rev {revision}: applied migrations are immutable")]
    ChecksumMismatch { block_id: String, revision: u32 },
}

/// Manages a WAL SQLite database, per-brick migrations, hot backups, and settings history.
pub struct SqlLedger {
    conn: Connection,
    db_path: Option<PathBuf>,
    backup_dir: Option<PathBuf>,
    /// One copy, from before the first change, serves the whole start: each brick migrates by itself.
    backed_up: bool,
}

impl SqlLedger {
    pub fn open(path: &Path) -> Result<Self, LedgerError> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(path)?;
        let backup_dir = path.parent().map(|p| p.join("backups"));
        Self::init(conn, Some(path.to_path_buf()), backup_dir)
    }

    pub fn open_with_backup_dir(path: &Path, backup_dir: PathBuf) -> Result<Self, LedgerError> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(path)?;
        Self::init(conn, Some(path.to_path_buf()), Some(backup_dir))
    }

    pub fn open_in_memory() -> Result<Self, LedgerError> {
        let conn = Connection::open_in_memory()?;
        Self::init(conn, None, None)
    }

    fn init(
        conn: Connection,
        db_path: Option<PathBuf>,
        backup_dir: Option<PathBuf>,
    ) -> Result<Self, LedgerError> {
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA foreign_keys = ON;
             PRAGMA busy_timeout = 5000;
             CREATE TABLE IF NOT EXISTS _sql_ledger_revisions (
                 block_id TEXT NOT NULL,
                 revision INTEGER NOT NULL,
                 checksum TEXT NOT NULL,
                 description TEXT NOT NULL,
                 applied_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
                 PRIMARY KEY (block_id, revision)
             );
             CREATE TABLE IF NOT EXISTS ledger_settings (
                 key TEXT PRIMARY KEY,
                 value TEXT NOT NULL,
                 updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
             );
             CREATE TABLE IF NOT EXISTS ledger_settings_history (
                 id INTEGER PRIMARY KEY AUTOINCREMENT,
                 key TEXT NOT NULL,
                 previous_value TEXT,
                 new_value TEXT NOT NULL,
                 changed_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
             );",
        )?;
        Ok(Self {
            conn,
            db_path,
            backup_dir,
            backed_up: false,
        })
    }

    pub fn connection(&self) -> &Connection {
        &self.conn
    }

    pub fn connection_mut(&mut self) -> &mut Connection {
        &mut self.conn
    }

    pub fn db_path(&self) -> Option<&Path> {
        self.db_path.as_deref()
    }

    /// Creates a consistent hot backup using SQLite's online backup API.
    pub fn backup_to(&self, destination: &Path) -> Result<(), LedgerError> {
        if let Some(parent) = destination.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut dst = Connection::open(destination)?;
        let backup = Backup::new(&self.conn, &mut dst)?;
        backup.run_to_completion(64, Duration::from_millis(10), None)?;
        Ok(())
    }

    /// Applies unapplied migrations atomically per revision, verifying checksums of prior ones.
    ///
    /// Automatically writes a hot backup first when pending migrations exist on a file-backed DB.
    pub fn apply_migrations(&mut self, migrations: &[SqlMigration]) -> Result<usize, LedgerError> {
        let mut last_rev: std::collections::HashMap<&str, u32> = std::collections::HashMap::new();
        let mut pending: Vec<(&SqlMigration, String)> = Vec::new();

        for m in migrations {
            if !valid_block_id(&m.block_id) {
                return Err(LedgerError::InvalidBlockId(m.block_id.clone()));
            }
            if let Some(&prev) = last_rev.get(m.block_id.as_str())
                && m.revision <= prev
            {
                return Err(LedgerError::NonMonotonicRevision {
                    block_id: m.block_id.clone(),
                    revision: m.revision,
                });
            }
            last_rev.insert(m.block_id.as_str(), m.revision);

            let checksum = sha256_hex(m.sql.as_bytes());
            let existing: Option<String> = self
                .conn
                .query_row(
                    "SELECT checksum FROM _sql_ledger_revisions WHERE block_id = ?1 AND revision = ?2",
                    params![m.block_id, m.revision],
                    |row| row.get(0),
                )
                .optional()?;

            if let Some(applied_sum) = existing {
                if applied_sum != checksum {
                    return Err(LedgerError::ChecksumMismatch {
                        block_id: m.block_id.clone(),
                        revision: m.revision,
                    });
                }
            } else {
                pending.push((m, checksum));
            }
        }

        if pending.is_empty() {
            return Ok(0);
        }

        // Write a pre-migration hot backup for file-backed databases.
        if self.db_path.is_some()
            && !self.backed_up
            && let Some(ref bdir) = self.backup_dir
        {
            let stamp = Utc::now().format("%Y%m%dT%H%M%S%.3fZ");
            let dest = bdir.join(format!("catbot_v2-{stamp}.db"));
            self.backup_to(&dest)?;
            self.backed_up = true;
        }

        let mut applied_count = 0usize;
        for (m, checksum) in pending {
            let tx = self.conn.transaction()?;
            tx.execute_batch(&m.sql)?;
            tx.execute(
                "INSERT INTO _sql_ledger_revisions (block_id, revision, checksum, description)
                 VALUES (?1, ?2, ?3, ?4)",
                params![m.block_id, m.revision, checksum, m.description],
            )?;
            tx.commit()?;
            applied_count += 1;
        }
        Ok(applied_count)
    }

    pub fn applied_revisions(&self) -> Result<Vec<AppliedRevision>, LedgerError> {
        let mut stmt = self.conn.prepare(
            "SELECT block_id, revision, checksum, description, applied_at
             FROM _sql_ledger_revisions
             ORDER BY block_id ASC, revision ASC",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(AppliedRevision {
                block_id: r.get(0)?,
                revision: r.get(1)?,
                checksum: r.get(2)?,
                description: r.get(3)?,
                applied_at: r.get(4)?,
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    /// Reads a setting stored in the `ledger` SQL block.
    pub fn get_setting(&self, key: &str) -> Result<Option<String>, LedgerError> {
        Ok(self
            .conn
            .query_row(
                "SELECT value FROM ledger_settings WHERE key = ?1",
                params![key],
                |r| r.get(0),
            )
            .optional()?)
    }

    /// Writes a setting and appends the previous value to `ledger_settings_history` for Undo.
    pub fn set_setting(&mut self, key: &str, value: &str) -> Result<(), LedgerError> {
        let tx = self.conn.transaction()?;
        let prev: Option<String> = tx
            .query_row(
                "SELECT value FROM ledger_settings WHERE key = ?1",
                params![key],
                |r| r.get(0),
            )
            .optional()?;
        tx.execute(
            "INSERT INTO ledger_settings (key, value, updated_at)
             VALUES (?1, ?2, strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
             ON CONFLICT(key) DO UPDATE SET
               value = excluded.value,
               updated_at = excluded.updated_at",
            params![key, value],
        )?;
        tx.execute(
            "INSERT INTO ledger_settings_history (key, previous_value, new_value)
             VALUES (?1, ?2, ?3)",
            params![key, prev, value],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Reverts the most recent change to `key`, returning the restored value if any.
    pub fn undo_setting(&mut self, key: &str) -> Result<Option<String>, LedgerError> {
        let tx = self.conn.transaction()?;
        let last: Option<(i64, Option<String>)> = tx
            .query_row(
                "SELECT id, previous_value FROM ledger_settings_history
                 WHERE key = ?1 ORDER BY id DESC LIMIT 1",
                params![key],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;

        let Some((hist_id, prev)) = last else {
            return Ok(None);
        };

        tx.execute(
            "DELETE FROM ledger_settings_history WHERE id = ?1",
            params![hist_id],
        )?;
        match &prev {
            Some(v) => {
                tx.execute(
                    "INSERT INTO ledger_settings (key, value, updated_at)
                     VALUES (?1, ?2, strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
                     ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
                    params![key, v],
                )?;
            }
            None => {
                tx.execute("DELETE FROM ledger_settings WHERE key = ?1", params![key])?;
            }
        }
        tx.commit()?;
        Ok(prev)
    }

    /// Reclaims idle SQLite page cache memory under memory pressure.
    pub fn shrink_memory(&self) -> Result<(), LedgerError> {
        self.conn.execute_batch("PRAGMA shrink_memory;")?;
        Ok(())
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for b in digest {
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

fn valid_block_id(id: &str) -> bool {
    (1..=64).contains(&id.len())
        && id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verifies_checksums_rolls_back_bad_sql_and_creates_hot_backup() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("catbot_v2.db");
        let backup_dir = dir.path().join("backups");
        let mut ledger = SqlLedger::open_with_backup_dir(&db_path, backup_dir.clone()).unwrap();

        let m1 = SqlMigration {
            block_id: "memory_index".into(),
            revision: 1,
            description: "create notes table".into(),
            sql: "CREATE TABLE memory_notes (id TEXT PRIMARY KEY, body TEXT NOT NULL);".into(),
        };
        assert_eq!(ledger.apply_migrations(std::slice::from_ref(&m1)).unwrap(), 1);
        assert_eq!(ledger.apply_migrations(std::slice::from_ref(&m1)).unwrap(), 0);

        // Hot backup should exist from the pending migration.
        let backups: Vec<_> = std::fs::read_dir(&backup_dir).unwrap().collect();
        assert_eq!(backups.len(), 1);
        // The next brick's tables come under the same copy, made before any of them.
        let m2 = SqlMigration { block_id: "other_brick".into(), sql: "CREATE TABLE other (id TEXT);".into(), ..m1.clone() };
        assert_eq!(ledger.apply_migrations(&[m2]).unwrap(), 1);
        assert_eq!(std::fs::read_dir(&backup_dir).unwrap().count(), 1);

        // Mutating an already-applied migration must fail checksum check.
        let tampered = SqlMigration {
            sql: "CREATE TABLE memory_notes (id TEXT PRIMARY KEY);".into(),
            ..m1
        };
        assert!(matches!(
            ledger.apply_migrations(&[tampered]),
            Err(LedgerError::ChecksumMismatch { .. })
        ));

        // Failing migration rolls back cleanly without affecting prior blocks.
        let bad = SqlMigration {
            block_id: "broken_block".into(),
            revision: 1,
            description: "intentional failure".into(),
            sql: "CREATE TABLE partial_table (id INT); INVALID SQL SYNTAX;".into(),
        };
        assert!(ledger.apply_migrations(&[bad]).is_err());

        // Settings + Undo works transactionally.
        ledger.set_setting("ui.theme", "midnight").unwrap();
        ledger.set_setting("ui.theme", "slate").unwrap();
        assert_eq!(ledger.get_setting("ui.theme").unwrap().as_deref(), Some("slate"));
        assert_eq!(ledger.undo_setting("ui.theme").unwrap().as_deref(), Some("midnight"));
        assert_eq!(ledger.get_setting("ui.theme").unwrap().as_deref(), Some("midnight"));
        ledger.shrink_memory().unwrap();
    }
}
