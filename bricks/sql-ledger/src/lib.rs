//! Shared SQLite WAL migration ledger (`sql.pool/v1`).
//!
//! Each brick owns its own SQL schema revisions, tracked independently by `(block_id, revision)`.
//! Migrations run inside explicit transactions and never mutate already-applied revisions.

use std::path::Path;

use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use thiserror::Error;

pub const CONTRACT: &str = "sql.pool/v1";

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
    pub description: String,
    pub applied_at: String,
}

#[derive(Debug, Error)]
pub enum LedgerError {
    #[error("sqlite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("invalid block_id '{0}': must be 1..=64 ASCII lowercase, digits, '-' or '_'")]
    InvalidBlockId(String),
    #[error("migrations for block '{block_id}' are not strictly increasing at revision {revision}")]
    NonMonotonicRevision { block_id: String, revision: u32 },
}

/// Manages a WAL SQLite database and per-brick schema migration ledger.
pub struct SqlLedger {
    conn: Connection,
}

impl SqlLedger {
    pub fn open(path: &Path) -> Result<Self, LedgerError> {
        let conn = Connection::open(path)?;
        Self::init(conn)
    }

    pub fn open_in_memory() -> Result<Self, LedgerError> {
        let conn = Connection::open_in_memory()?;
        Self::init(conn)
    }

    fn init(conn: Connection) -> Result<Self, LedgerError> {
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA foreign_keys = ON;
             PRAGMA busy_timeout = 5000;
             CREATE TABLE IF NOT EXISTS _sql_ledger_revisions (
                 block_id TEXT NOT NULL,
                 revision INTEGER NOT NULL,
                 description TEXT NOT NULL,
                 applied_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
                 PRIMARY KEY (block_id, revision)
             );",
        )?;
        Ok(Self { conn })
    }

    pub fn connection(&self) -> &Connection {
        &self.conn
    }

    pub fn connection_mut(&mut self) -> &mut Connection {
        &mut self.conn
    }

    /// Applies unapplied migrations for one or more bricks atomically per revision.
    pub fn apply_migrations(&mut self, migrations: &[SqlMigration]) -> Result<usize, LedgerError> {
        let mut last_rev: std::collections::HashMap<&str, u32> = std::collections::HashMap::new();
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
        }

        let mut applied_count = 0usize;
        for m in migrations {
            let exists: bool = self.conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM _sql_ledger_revisions WHERE block_id = ?1 AND revision = ?2)",
                params![m.block_id, m.revision],
                |row| row.get(0),
            )?;
            if exists {
                continue;
            }
            let tx = self.conn.transaction()?;
            tx.execute_batch(&m.sql)?;
            tx.execute(
                "INSERT INTO _sql_ledger_revisions (block_id, revision, description) VALUES (?1, ?2, ?3)",
                params![m.block_id, m.revision, m.description],
            )?;
            tx.commit()?;
            applied_count += 1;
        }
        Ok(applied_count)
    }

    pub fn applied_revisions(&self) -> Result<Vec<AppliedRevision>, LedgerError> {
        let mut stmt = self.conn.prepare(
            "SELECT block_id, revision, description, applied_at
             FROM _sql_ledger_revisions
             ORDER BY block_id ASC, revision ASC",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(AppliedRevision {
                block_id: r.get(0)?,
                revision: r.get(1)?,
                description: r.get(2)?,
                applied_at: r.get(3)?,
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    /// Reclaims idle SQLite page cache memory under memory pressure.
    pub fn shrink_memory(&self) -> Result<(), LedgerError> {
        self.conn.execute_batch("PRAGMA shrink_memory;")?;
        Ok(())
    }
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
    fn applies_per_block_migrations_idempotently_and_rolls_back_on_error() {
        let mut ledger = SqlLedger::open_in_memory().unwrap();
        let m1 = SqlMigration {
            block_id: "memory_index".into(),
            revision: 1,
            description: "create notes table".into(),
            sql: "CREATE TABLE memory_notes (id TEXT PRIMARY KEY, body TEXT NOT NULL);".into(),
        };
        assert_eq!(ledger.apply_migrations(std::slice::from_ref(&m1)).unwrap(), 1);
        // Re-applying is a no-op.
        assert_eq!(ledger.apply_migrations(&[m1]).unwrap(), 0);

        // A failing migration rolls back cleanly without affecting prior blocks.
        let bad = SqlMigration {
            block_id: "broken_block".into(),
            revision: 1,
            description: "intentional failure".into(),
            sql: "CREATE TABLE partial_table (id INT); INVALID SQL SYNTAX;".into(),
        };
        assert!(ledger.apply_migrations(&[bad]).is_err());

        let revs = ledger.applied_revisions().unwrap();
        assert_eq!(revs.len(), 1);
        assert_eq!(revs[0].block_id, "memory_index");
        ledger.shrink_memory().unwrap();
    }
}
