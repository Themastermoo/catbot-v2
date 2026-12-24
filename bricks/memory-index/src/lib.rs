//! Pure-Rust local Markdown & SQLite FTS5 memory index (`memory.query/v1`, `memory.map/v1`).
//!
//! Indexes Markdown vaults (`VaultCodex`, `CatbotMemory`, and project `docs/` folders) completely
//! offline into SQLite FTS5, separating per-bot private memory banks from shared-team banks.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

use chrono::Utc;
use rusqlite::params;
use serde::{Deserialize, Serialize};
use sql_ledger::{SqlLedger, SqlMigration};
use thiserror::Error;
use walkdir::WalkDir;

pub const QUERY_CONTRACT: &str = "memory.query/v1";
pub const MAP_CONTRACT: &str = "memory.map/v1";
pub const SQL_BLOCK_ID: &str = "memory";

pub fn migrations() -> Vec<SqlMigration> {
    vec![SqlMigration {
        block_id: SQL_BLOCK_ID.into(),
        revision: 1,
        description: "create memory_banks, memory_files, and SQLite FTS5 memory_fts tables".into(),
        sql: "CREATE TABLE IF NOT EXISTS memory_banks (
                  bank_id TEXT PRIMARY KEY,
                  scope TEXT NOT NULL,
                  owner_id TEXT,
                  root_path TEXT NOT NULL,
                  updated_at TEXT NOT NULL
              );
              CREATE TABLE IF NOT EXISTS memory_files (
                  bank_id TEXT NOT NULL REFERENCES memory_banks(bank_id) ON DELETE CASCADE,
                  rel_path TEXT NOT NULL,
                  title TEXT NOT NULL,
                  summary TEXT NOT NULL,
                  body TEXT NOT NULL,
                  indexed_at TEXT NOT NULL,
                  PRIMARY KEY (bank_id, rel_path)
              );
              CREATE VIRTUAL TABLE IF NOT EXISTS memory_fts USING fts5(
                  bank_id UNINDEXED,
                  rel_path UNINDEXED,
                  title,
                  summary,
                  body
              );"
            .into(),
    }]
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum BankScope {
    PrivateBot(String),
    SharedTeam(String),
    GlobalReadOnly,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryHit {
    pub bank_id: String,
    pub rel_path: String,
    pub title: String,
    pub summary: String,
    pub snippet: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FolderMapEntry {
    pub folder: String,
    pub note_count: usize,
}

#[derive(Debug, Error)]
pub enum MemoryError {
    #[error("ledger error: {0}")]
    Ledger(#[from] sql_ledger::LedgerError),
    #[error("sqlite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("access denied to memory bank '{0}'")]
    AccessDenied(String),
}

/// Pure-Rust SQLite FTS5 Markdown indexer with bank-level ACL filtering.
pub struct SqliteMemoryIndex {
    ledger: Arc<Mutex<SqlLedger>>,
}

impl SqliteMemoryIndex {
    pub fn new(ledger: Arc<Mutex<SqlLedger>>) -> Result<Self, MemoryError> {
        ledger.lock().unwrap().apply_migrations(&migrations())?;
        Ok(Self { ledger })
    }

    pub fn register_bank(
        &self,
        bank_id: &str,
        scope: &BankScope,
        root_path: &Path,
    ) -> Result<(), MemoryError> {
        let (scope_kind, owner_id) = match scope {
            BankScope::PrivateBot(b) => ("bot", Some(b.as_str())),
            BankScope::SharedTeam(t) => ("team", Some(t.as_str())),
            BankScope::GlobalReadOnly => ("global", None),
        };
        let guard = self.ledger.lock().unwrap();
        guard.connection().execute(
            "INSERT OR REPLACE INTO memory_banks (bank_id, scope, owner_id, root_path, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                bank_id,
                scope_kind,
                owner_id,
                root_path.to_string_lossy().to_string(),
                Utc::now().to_rfc3339()
            ],
        )?;
        Ok(())
    }

    /// Scans all `.md` files under `root_path` and refreshes the FTS5 index for `bank_id`.
    pub fn index_directory(&self, bank_id: &str, root_path: &Path) -> Result<usize, MemoryError> {
        let mut docs: Vec<(String, String, String, String)> = Vec::new();
        for entry in WalkDir::new(root_path)
            .follow_links(false)
            .into_iter()
            .filter_entry(|e| {
                let name = e.file_name().to_string_lossy();
                !name.starts_with('.') && name != "target" && name != "node_modules"
            })
            .flatten()
        {
            if !entry.file_type().is_file() {
                continue;
            }
            if entry.path().extension().and_then(|e| e.to_str()) != Some("md") {
                continue;
            }
            let Ok(rel) = entry.path().strip_prefix(root_path) else {
                continue;
            };
            let Ok(body) = std::fs::read_to_string(entry.path()) else {
                continue;
            };
            let rel_s = rel.to_string_lossy().replace('\\', "/");
            let title = extract_title(&rel_s, &body);
            let summary = extract_summary(&body);
            docs.push((rel_s, title, summary, body));
        }

        let now = Utc::now().to_rfc3339();
        let mut guard = self.ledger.lock().unwrap();
        let tx = guard.connection_mut().transaction()?;
        tx.execute("DELETE FROM memory_files WHERE bank_id = ?1", params![bank_id])?;
        tx.execute("DELETE FROM memory_fts WHERE bank_id = ?1", params![bank_id])?;

        for (rel_s, title, summary, body) in &docs {
            tx.execute(
                "INSERT INTO memory_files (bank_id, rel_path, title, summary, body, indexed_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![bank_id, rel_s, title, summary, body, now],
            )?;
            tx.execute(
                "INSERT INTO memory_fts (bank_id, rel_path, title, summary, body)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![bank_id, rel_s, title, summary, body],
            )?;
        }
        tx.commit()?;
        Ok(docs.len())
    }

    /// Searches FTS5 strictly across banks the requesting bot is permitted to read.
    pub fn query_for_bot(
        &self,
        bot_id: &str,
        bot_teams: &[String],
        query: &str,
        limit: usize,
    ) -> Result<Vec<MemoryHit>, MemoryError> {
        let safe_q = sanitize_fts_query(query);
        if safe_q.is_empty() {
            return Ok(Vec::new());
        }

        let guard = self.ledger.lock().unwrap();
        let conn = guard.connection();

        let allowed_banks = permitted_banks(conn, bot_id, bot_teams)?;
        if allowed_banks.is_empty() {
            return Ok(Vec::new());
        }

        let mut stmt = conn.prepare(
            "SELECT bank_id, rel_path, title, summary, snippet(memory_fts, 4, '[', ']', '...', 14)
             FROM memory_fts
             WHERE memory_fts MATCH ?1
             ORDER BY rank
             LIMIT ?2",
        )?;

        let fetch_limit = (limit.max(1) * 4) as i64;
        let rows = stmt.query_map(params![safe_q, fetch_limit], |r| {
            Ok(MemoryHit {
                bank_id: r.get(0)?,
                rel_path: r.get(1)?,
                title: r.get(2)?,
                summary: r.get(3)?,
                snippet: r.get(4)?,
            })
        })?;

        let mut hits = Vec::new();
        for row in rows {
            let hit = row?;
            if allowed_banks.contains(&hit.bank_id) {
                hits.push(hit);
                if hits.len() >= limit {
                    break;
                }
            }
        }
        Ok(hits)
    }

    /// Returns a compact folder-only map of indexed Markdown notes for small-context local models.
    pub fn folder_map(&self, bank_id: &str) -> Result<Vec<FolderMapEntry>, MemoryError> {
        let guard = self.ledger.lock().unwrap();
        let conn = guard.connection();
        let mut stmt = conn.prepare("SELECT rel_path FROM memory_files WHERE bank_id = ?1")?;
        let rows = stmt.query_map(params![bank_id], |r| r.get::<_, String>(0))?;
        let mut counts: BTreeMap<String, usize> = BTreeMap::new();
        for r in rows {
            let rel = r?;
            let folder = rel
                .rsplit_once('/')
                .map(|(dir, _)| dir.to_string())
                .unwrap_or_else(|| ".".into());
            *counts.entry(folder).or_insert(0) += 1;
        }
        Ok(counts
            .into_iter()
            .map(|(folder, note_count)| FolderMapEntry { folder, note_count })
            .collect())
    }
}

fn permitted_banks(
    conn: &rusqlite::Connection,
    bot_id: &str,
    bot_teams: &[String],
) -> Result<Vec<String>, MemoryError> {
    let mut stmt = conn.prepare("SELECT bank_id, scope, owner_id FROM memory_banks")?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, Option<String>>(2)?,
        ))
    })?;
    let mut allowed = Vec::new();
    for r in rows {
        let (bank_id, scope, owner) = r?;
        let ok = match scope.as_str() {
            "global" => true,
            "bot" => owner.as_deref() == Some(bot_id),
            "team" => owner
                .as_deref()
                .is_some_and(|t| bot_teams.iter().any(|bt| bt == t)),
            _ => false,
        };
        if ok {
            allowed.push(bank_id);
        }
    }
    Ok(allowed)
}

fn extract_title(rel_path: &str, body: &str) -> String {
    for line in body.lines().take(40) {
        if let Some(rest) = line.strip_prefix("# ") {
            let t = rest.trim();
            if !t.is_empty() {
                return t.to_string();
            }
        }
    }
    Path::new(rel_path)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(rel_path)
        .to_string()
}

fn extract_summary(body: &str) -> String {
    for line in body.lines().take(20) {
        if let Some(rest) = line.strip_prefix("summary:") {
            return rest.trim().trim_matches('"').to_string();
        }
    }
    String::new()
}

fn sanitize_fts_query(raw: &str) -> String {
    raw.split_whitespace()
        .map(|tok| {
            tok.chars()
                .filter(|c| c.is_alphanumeric() || *c == '_' || *c == '-')
                .collect::<String>()
        })
        .filter(|t| !t.is_empty())
        .map(|t| format!("\"{t}\""))
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn indexes_markdown_and_enforces_private_vs_shared_bank_acls() {
        let tmp = tempfile::tempdir().unwrap();
        let bot_a_dir = tmp.path().join("bot_a");
        let bot_b_dir = tmp.path().join("bot_b");
        let team_dir = tmp.path().join("studio_team");
        std::fs::create_dir_all(&bot_a_dir).unwrap();
        std::fs::create_dir_all(&bot_b_dir).unwrap();
        std::fs::create_dir_all(&team_dir).unwrap();

        std::fs::write(
            bot_a_dir.join("secret_note.md"),
            "---\nsummary: Bot A private draft\n---\n# Secret A\nQuantum shader trick.",
        )
        .unwrap();
        std::fs::write(
            bot_b_dir.join("private_b.md"),
            "# Secret B\nQuantum shader recipe only for B.",
        )
        .unwrap();
        std::fs::write(
            team_dir.join("shared_plan.md"),
            "# Studio Plan\nShared quantum lighting checklist.",
        )
        .unwrap();

        let ledger = Arc::new(Mutex::new(SqlLedger::open_in_memory().unwrap()));
        let idx = SqliteMemoryIndex::new(ledger).unwrap();
        idx.register_bank("priv-a", &BankScope::PrivateBot("bot-a".into()), &bot_a_dir)
            .unwrap();
        idx.register_bank("priv-b", &BankScope::PrivateBot("bot-b".into()), &bot_b_dir)
            .unwrap();
        idx.register_bank(
            "team-studio",
            &BankScope::SharedTeam("studio".into()),
            &team_dir,
        )
        .unwrap();

        assert_eq!(idx.index_directory("priv-a", &bot_a_dir).unwrap(), 1);
        assert_eq!(idx.index_directory("priv-b", &bot_b_dir).unwrap(), 1);
        assert_eq!(idx.index_directory("team-studio", &team_dir).unwrap(), 1);

        // Bot A sees its own bank and the shared studio bank, never Bot B's private bank.
        let hits = idx
            .query_for_bot("bot-a", &["studio".into()], "quantum", 10)
            .unwrap();
        assert_eq!(hits.len(), 2);
        assert!(hits.iter().all(|h| h.bank_id != "priv-b"));

        let map = idx.folder_map("team-studio").unwrap();
        assert_eq!(map.len(), 1);
        assert_eq!(map[0].note_count, 1);
    }
}
