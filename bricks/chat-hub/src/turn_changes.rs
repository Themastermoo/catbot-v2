//! What each turn changed in a bot's folder, and taking it back (`thread_checkpoints`).
//!
//! The snapshots themselves are `workspace_tools::checkpoints`, in Catbot's own store. Rows with
//! an empty `store` come from an older Catbot that committed in the person's own folder. They
//! are never listed or used.

use std::path::{Path, PathBuf};

use chrono::Utc;
use rusqlite::params;
use serde::{Deserialize, Serialize};
use uuid::Uuid;
use workspace_tools::checkpoints::{ChangedFile, Checkpoints};

use crate::{ChatHubError, SqliteChatHub};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadCheckpoint {
    pub id: i64,
    pub thread_id: Uuid,
    pub bot_id: String,
    pub workspace_dir: PathBuf,
    pub before_commit: String,
    pub after_commit: Option<String>,
    pub created_at: String,
    pub store: String,
    pub files: Vec<ChangedFile>,
    pub undone: bool,
    #[serde(default)]
    pub turn_id: Option<Uuid>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UndoOutcome {
    pub checkpoint: ThreadCheckpoint,
    /// Files put back.
    pub files: Vec<String>,
    /// Files left alone because they changed again since the turn.
    pub kept: Vec<String>,
}

/// Snapshots off the async threads. None: no checkpoint this turn (no git, no folder).
pub(crate) async fn snapshot(points: Option<Checkpoints>, label: &'static str) -> Option<String> {
    let points = points?;
    tokio::task::spawn_blocking(move || points.snapshot(label)).await.ok()?.ok()
}

impl SqliteChatHub {
    /// After a turn: a row, if the folder changed since `before`.
    pub(crate) async fn record_turn_changes(
        &self,
        thread_id: Uuid,
        turn_id: Uuid,
        bot_id: &str,
        workspace_dir: &Path,
        points: Checkpoints,
        before: String,
    ) -> Option<ThreadCheckpoint> {
        let after = snapshot(Some(points.clone()), "after a turn").await?;
        let store = points.store_name();
        let (b, a) = (before.clone(), after.clone());
        let files = tokio::task::spawn_blocking(move || points.changes(&b, &a)).await.ok()?.ok()?;
        if files.is_empty() {
            return None;
        }
        let created_at = Utc::now().to_rfc3339();
        let guard = self.ledger.lock().unwrap();
        guard
            .connection()
            .execute(
                "INSERT INTO thread_checkpoints
                 (thread_id, bot_id, workspace_dir, before_commit, after_commit, created_at, store, files_json, turn_id)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                params![
                    thread_id.to_string(),
                    bot_id,
                    workspace_dir.display().to_string(),
                    before,
                    after,
                    created_at,
                    store,
                    serde_json::to_string(&files).unwrap_or_else(|_| "[]".into()),
                    turn_id.to_string(),
                ],
            )
            .ok()?;
        Some(ThreadCheckpoint {
            id: guard.connection().last_insert_rowid(),
            thread_id,
            bot_id: bot_id.into(),
            workspace_dir: workspace_dir.to_path_buf(),
            before_commit: before,
            after_commit: Some(after),
            created_at,
            store,
            files,
            undone: false,
            turn_id: Some(turn_id),
        })
    }

    /// The turns of this chat that changed files, newest first.
    pub fn list_checkpoints(&self, thread_id: Uuid) -> Result<Vec<ThreadCheckpoint>, ChatHubError> {
        let guard = self.ledger.lock().unwrap();
        let mut stmt = guard.connection().prepare(
            "SELECT id, bot_id, workspace_dir, before_commit, after_commit, created_at, store, files_json, undone, turn_id
             FROM thread_checkpoints
             WHERE thread_id = ?1 AND store <> '' AND after_commit IS NOT NULL
             ORDER BY id DESC LIMIT 200",
        )?;
        let rows = stmt.query_map(params![thread_id.to_string()], |r| {
            Ok(ThreadCheckpoint {
                id: r.get(0)?,
                thread_id,
                bot_id: r.get(1)?,
                workspace_dir: PathBuf::from(r.get::<_, String>(2)?),
                before_commit: r.get(3)?,
                after_commit: r.get(4)?,
                created_at: r.get(5)?,
                store: r.get(6)?,
                files: serde_json::from_str(&r.get::<_, String>(7)?).unwrap_or_default(),
                undone: r.get::<_, i64>(8)? != 0,
                turn_id: r.get::<_, Option<String>>(9)?.and_then(|s| Uuid::parse_str(&s).ok()),
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// The checkpoint and its store, checked to belong together.
    fn points_of(&self, thread_id: Uuid, checkpoint_id: i64, store: &Path) -> Result<(ThreadCheckpoint, Checkpoints), ChatHubError> {
        let found = self
            .list_checkpoints(thread_id)?
            .into_iter()
            .find(|c| c.id == checkpoint_id)
            .ok_or_else(|| ChatHubError::Refused("There are no such changes in this chat.".into()))?;
        let points = Checkpoints::new(store, &found.workspace_dir).map_err(|e| ChatHubError::Refused(e.to_string()))?;
        if points.store_name() != found.store {
            return Err(ChatHubError::Refused("This folder has moved since that turn, so it cannot be undone.".into()));
        }
        Ok((found, points))
    }

    /// What one turn changed, as a patch.
    pub fn checkpoint_patch(&self, thread_id: Uuid, checkpoint_id: i64, store: &Path) -> Result<String, ChatHubError> {
        let (found, points) = self.points_of(thread_id, checkpoint_id, store)?;
        points
            .patch(&found.before_commit, found.after_commit.as_deref().unwrap_or_default())
            .map_err(|e| ChatHubError::Refused(e.to_string()))
    }

    /// Takes back the newest turn of this chat that changed files and is not undone yet.
    pub fn undo_last_checkpoint(&self, thread_id: Uuid, store: &Path) -> Result<UndoOutcome, ChatHubError> {
        let latest = self
            .list_checkpoints(thread_id)?
            .into_iter()
            .find(|c| !c.undone)
            .ok_or_else(|| ChatHubError::Refused("There are no file changes to undo in this chat.".into()))?;
        self.undo_checkpoint(thread_id, latest.id, store)
    }

    /// Takes back what one turn changed, and nothing else.
    pub fn undo_checkpoint(&self, thread_id: Uuid, checkpoint_id: i64, store: &Path) -> Result<UndoOutcome, ChatHubError> {
        let (mut found, points) = self.points_of(thread_id, checkpoint_id, store)?;
        if found.undone {
            return Err(ChatHubError::Refused("These changes are undone already.".into()));
        }
        let done = points
            .undo(&found.before_commit, found.after_commit.as_deref().unwrap_or_default())
            .map_err(|e| ChatHubError::Refused(e.to_string()))?;
        self.mark_undone(checkpoint_id, true, Some(&done.undo_point))?;
        found.undone = true;
        Ok(UndoOutcome { checkpoint: found, files: done.files, kept: done.kept })
    }

    /// Puts an undone turn's changes back, again without touching what changed since.
    pub fn redo_checkpoint(&self, thread_id: Uuid, checkpoint_id: i64, store: &Path) -> Result<UndoOutcome, ChatHubError> {
        let (mut found, points) = self.points_of(thread_id, checkpoint_id, store)?;
        if !found.undone {
            return Err(ChatHubError::Refused("These changes are not undone.".into()));
        }
        // Undoing from "after" to "before" is the turn again.
        let done = points
            .undo(found.after_commit.as_deref().unwrap_or_default(), &found.before_commit)
            .map_err(|e| ChatHubError::Refused(e.to_string()))?;
        self.mark_undone(checkpoint_id, false, None)?;
        found.undone = false;
        Ok(UndoOutcome { checkpoint: found, files: done.files, kept: done.kept })
    }

    fn mark_undone(&self, id: i64, undone: bool, undo_point: Option<&str>) -> Result<(), ChatHubError> {
        // An undo and then a redo that the bot never heard of cancel out.
        self.ledger.lock().unwrap().connection().execute(
            "UPDATE thread_checkpoints SET undone = ?1, undo_point = ?2, untold = 1 - untold WHERE id = ?3",
            params![undone, undo_point, id],
        )?;
        Ok(())
    }

    /// The undone and redone turns the bot has not heard about, in words, now marked as told.
    pub(crate) fn tell_undone(&self, thread_id: Uuid) -> Result<Vec<String>, ChatHubError> {
        let guard = self.ledger.lock().unwrap();
        let conn = guard.connection();
        let mut stmt = conn.prepare("SELECT files_json, undone FROM thread_checkpoints WHERE thread_id = ?1 AND untold = 1 ORDER BY id")?;
        let rows = stmt.query_map(params![thread_id.to_string()], |r| Ok((r.get::<_, String>(0)?, r.get::<_, bool>(1)?)))?;
        let mut told = Vec::new();
        for row in rows {
            let (files, undone) = row?;
            let files: Vec<ChangedFile> = serde_json::from_str(&files).unwrap_or_default();
            let mut names: Vec<&str> = files.iter().take(5).map(|f| f.path.as_str()).collect();
            if files.len() > 5 {
                names.push("…");
            }
            let names = names.join(", ");
            told.push(if undone {
                format!("the person undid your changes to {names}; look at the files again before you change them")
            } else {
                format!("the person put back your changes to {names}")
            });
        }
        conn.execute("UPDATE thread_checkpoints SET untold = 0 WHERE thread_id = ?1", params![thread_id.to_string()])?;
        Ok(told)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sql_ledger::SqlLedger;
    use std::sync::{Arc, Mutex};

    #[tokio::test]
    async fn rows_from_the_old_way_are_never_used_and_a_turn_is_undone_once() {
        let tmp = tempfile::tempdir().unwrap();
        let (folder, store) = (tmp.path().join("project"), tmp.path().join("store"));
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("a.txt"), "mine\n").unwrap();
        let ledger = Arc::new(Mutex::new(SqlLedger::open_in_memory().unwrap()));
        // The database as an older Catbot left it, with a row of its own.
        let thread_id = Uuid::new_v4();
        {
            let mut guard = ledger.lock().unwrap();
            guard.apply_migrations(&crate::migrations()[..4]).unwrap();
            let now = Utc::now().to_rfc3339();
            let conn = guard.connection();
            conn.execute("INSERT INTO bot_profiles (bot_id, name, updated_at) VALUES ('b', 'B', ?1)", [&now]).unwrap();
            conn.execute(
                "INSERT INTO chat_threads (thread_id, bot_id, title, created_at, updated_at) VALUES (?1, 'b', 't', ?2, ?2)",
                params![thread_id.to_string(), now],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO thread_checkpoints (thread_id, bot_id, workspace_dir, before_commit, after_commit, created_at)
                 VALUES (?1, 'b', ?2, ?3, ?3, ?4)",
                params![thread_id.to_string(), folder.display().to_string(), "a".repeat(40), now],
            )
            .unwrap();
        }
        let hub = SqliteChatHub::new(ledger).unwrap();
        assert!(hub.list_checkpoints(thread_id).unwrap().is_empty());
        assert!(matches!(hub.undo_last_checkpoint(thread_id, &store), Err(ChatHubError::Refused(_))));
        assert_eq!(std::fs::read_to_string(folder.join("a.txt")).unwrap(), "mine\n");

        let points = Checkpoints::new(&store, &folder).unwrap();
        let before = snapshot(Some(points.clone()), "before").await.unwrap();
        assert!(hub.record_turn_changes(thread_id, Uuid::new_v4(), "b", &folder, points.clone(), before.clone()).await.is_none());
        std::fs::write(folder.join("a.txt"), "bot\n").unwrap();
        hub.record_turn_changes(thread_id, Uuid::new_v4(), "b", &folder, points, before).await.unwrap();
        let undone = hub.undo_last_checkpoint(thread_id, &store).unwrap();
        assert_eq!(undone.files, ["a.txt"]);
        assert_eq!(std::fs::read_to_string(folder.join("a.txt")).unwrap(), "mine\n");
        assert!(hub.undo_last_checkpoint(thread_id, &store).is_err(), "once only");
        assert!(hub.tell_undone(thread_id).unwrap()[0].contains("undid your changes to a.txt"));
        assert!(hub.tell_undone(thread_id).unwrap().is_empty());
        assert!(hub.checkpoint_patch(thread_id, undone.checkpoint.id, &store).unwrap().contains("+bot"));
        hub.redo_checkpoint(thread_id, undone.checkpoint.id, &store).unwrap();
        assert_eq!(std::fs::read_to_string(folder.join("a.txt")).unwrap(), "bot\n");
        assert!(hub.undo_checkpoint(Uuid::new_v4(), undone.checkpoint.id, &store).is_err(), "only from its own chat");
    }
}
