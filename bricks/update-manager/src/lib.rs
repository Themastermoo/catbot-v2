//! Updates & Rollback Brick (`update.manager/v1`).
//!
//! Stores versioned snapshots of the running binary and SQLite database before upgrades so the
//! user can roll back safely without losing today's chats (which are set aside beside the backup).

use rusqlite::{Connection, MAIN_DB, OpenFlags, backup::NO_PROGRESS};
use std::io::Read;
use std::path::{Path, PathBuf};

use chrono::Utc;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use thiserror::Error;

pub const CONTRACT: &str = "update.manager/v1";
const MAX_SNAPSHOTS: usize = 5;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateSnapshot {
    pub id: String,
    pub version: String,
    pub note: String,
    pub created_at: String,
    pub has_binary: bool,
    pub has_db: bool,
    pub binary_sha256: Option<String>,
    #[serde(default)]
    pub db_sha256: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct SettledState {
    pub version: String,
    pub settled_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RollbackResult {
    pub snapshot_id: String,
    pub version: String,
    pub binary_restored: bool,
    pub db_restored: bool,
    pub preserved_db_path: Option<String>,
}

#[derive(Debug, Error)]
pub enum UpdateError {
    #[error("snapshot '{0}' not found")]
    SnapshotNotFound(String),
    #[error("invalid snapshot id '{0}'")]
    InvalidId(String),
    #[error("snapshot is incomplete or inconsistent: {0}")]
    InvalidSnapshot(&'static str),
    #[error("sqlite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
}

pub struct UpdateManager {
    root: PathBuf,
}

impl UpdateManager {
    pub fn new(home_dir: &Path) -> Self {
        Self {
            root: home_dir.join("updates"),
        }
    }

    pub fn snapshots_dir(&self) -> PathBuf {
        self.root.join("snapshots")
    }

    pub fn settled(&self) -> Option<SettledState> {
        let p = self.root.join("settled.json");
        let raw = std::fs::read_to_string(p).ok()?;
        serde_json::from_str(&raw).ok()
    }

    pub fn mark_settled(&self, version: &str) -> Result<SettledState, UpdateError> {
        std::fs::create_dir_all(&self.root)?;
        let st = SettledState {
            version: version.to_string(),
            settled_at: Utc::now().to_rfc3339(),
        };
        std::fs::write(
            self.root.join("settled.json"),
            serde_json::to_vec_pretty(&st)?,
        )?;
        Ok(st)
    }

    pub fn list_snapshots(&self) -> Vec<UpdateSnapshot> {
        let dir = self.snapshots_dir();
        if !dir.is_dir() {
            return Vec::new();
        }
        let mut items = Vec::new();
        if let Ok(rd) = std::fs::read_dir(&dir) {
            for entry in rd.flatten() {
                if !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                    continue;
                }
                let manifest = entry.path().join("manifest.json");
                if let Ok(raw) = std::fs::read_to_string(&manifest)
                    && let Ok(snap) = serde_json::from_str::<UpdateSnapshot>(&raw)
                    && valid_id(&snap.id)
                    && entry.file_name() == snap.id.as_str()
                {
                    items.push(snap);
                }
            }
        }
        items.sort_by(|a, b| {
            b.created_at
                .cmp(&a.created_at)
                .then_with(|| b.id.cmp(&a.id))
        });
        items
    }

    pub fn create_snapshot(
        &self,
        version: &str,
        binary_path: Option<&Path>,
        db_path: Option<&Path>,
        note: &str,
    ) -> Result<UpdateSnapshot, UpdateError> {
        let now = Utc::now();
        let root = self.snapshots_dir();
        std::fs::create_dir_all(&root)?;
        let dir = tempfile::Builder::new()
            .prefix(&format!("snap-{}-", now.format("%Y%m%d-%H%M%S-%6f")))
            .tempdir_in(&root)?;
        let snap_dir = dir.path();
        let id = snap_dir.file_name().unwrap().to_string_lossy().into_owned();

        let binary_sha256 = if let Some(bin) = binary_path {
            let dest = snap_dir.join("catbot-v2.bin");
            std::fs::copy(bin, &dest)?;
            Some(sha256_file(&dest)?)
        } else {
            None
        };
        let has_binary = binary_sha256.is_some();
        let db_sha256 = if let Some(db) = db_path {
            let src = Connection::open_with_flags(db, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
            let copy = snap_dir.join("catbot.db");
            backup(&src, &copy)?;
            Some(sha256_file(&copy)?)
        } else {
            None
        };
        let has_db = db_sha256.is_some();
        let snap = UpdateSnapshot {
            id: id.clone(),
            version: version.to_string(),
            note: note.trim().to_string(),
            created_at: now.to_rfc3339_opts(chrono::SecondsFormat::Micros, false),
            has_binary,
            has_db,
            binary_sha256,
            db_sha256,
        };
        std::fs::write(
            snap_dir.join("manifest.json"),
            serde_json::to_vec_pretty(&snap)?,
        )?;
        let _ = dir.keep();
        self.prune_old();
        Ok(snap)
    }

    pub fn rollback_to(
        &self,
        snapshot_id: &str,
        target_binary: Option<&Path>,
        restore_db: bool,
        target_db: Option<&Path>,
    ) -> Result<RollbackResult, UpdateError> {
        if !valid_id(snapshot_id) {
            return Err(UpdateError::InvalidId(snapshot_id.into()));
        }
        let snap_dir = self.snapshots_dir().join(snapshot_id);
        let manifest_path = snap_dir.join("manifest.json");
        if !manifest_path.is_file() || snap_dir.is_symlink() {
            return Err(UpdateError::SnapshotNotFound(snapshot_id.into()));
        }
        let snap: UpdateSnapshot = serde_json::from_str(&std::fs::read_to_string(manifest_path)?)?;
        if snap.id != snapshot_id {
            return Err(UpdateError::InvalidSnapshot("manifest ID"));
        }

        // Verify exactly the staged file that will be installed, before changing either target.
        let staged = if let Some(dst) = target_binary {
            let parent = dst.parent().unwrap_or_else(|| Path::new("."));
            std::fs::create_dir_all(parent)?;
            let tmp = tempfile::NamedTempFile::new_in(parent)?;
            std::fs::copy(snap_dir.join("catbot-v2.bin"), tmp.path())?;
            if !snap.has_binary || Some(sha256_file(tmp.path())?) != snap.binary_sha256 {
                return Err(UpdateError::InvalidSnapshot("binary checksum"));
            }
            Some((tmp, dst))
        } else {
            None
        };

        let mut preserved_db_path = None;
        if restore_db {
            let dst = target_db.ok_or(UpdateError::InvalidSnapshot("database destination"))?;
            let saved = snap_dir.join("catbot.db");
            if !snap.has_db || !saved.is_file() {
                return Err(UpdateError::InvalidSnapshot("database missing"));
            }
            if let Some(expected) = &snap.db_sha256
                && sha256_file(&saved)? != *expected
            {
                return Err(UpdateError::InvalidSnapshot("database checksum"));
            }
            let src = Connection::open_with_flags(&saved, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
            if src.query_row("PRAGMA page_count", [], |r| r.get::<_, i64>(0))? == 0 {
                return Err(UpdateError::InvalidSnapshot("empty database"));
            }
            let check: String = src.query_row("PRAGMA quick_check", [], |row| row.get(0))?;
            if check != "ok" {
                return Err(UpdateError::InvalidSnapshot("database check"));
            }
            let existing = dst.exists();
            let mut conn = Connection::open(dst)?;
            // Retain the exclusive lock across the safety copy and restore. Refuse a busy WAL.
            conn.execute_batch("PRAGMA locking_mode=EXCLUSIVE; BEGIN EXCLUSIVE; COMMIT;")?;
            if existing {
                let aside = tempfile::Builder::new()
                    .prefix("catbot-before-rollback-")
                    .suffix(".db")
                    .tempfile_in(dst.parent().unwrap_or_else(|| Path::new(".")))?;
                backup(&conn, aside.path())?;
                let (_, path) = aside.keep().map_err(|e| e.error)?;
                preserved_db_path = Some(path.display().to_string());
            }
            // The connection already holds the exclusive lock. Do not retry a
            // busy destination forever if the platform cannot honor the lock.
            let copy = rusqlite::backup::Backup::new(&src, &mut conn)?;
            if copy.step(-1)? != rusqlite::backup::StepResult::Done {
                return Err(UpdateError::InvalidSnapshot("database restore incomplete"));
            }
        }

        if let Some((file, dst)) = staged {
            file.persist(dst).map_err(|e| e.error)?;
        }
        let db_restored = restore_db;
        let binary_restored = target_binary.is_some();
        Ok(RollbackResult {
            snapshot_id: snap.id,
            version: snap.version,
            binary_restored,
            db_restored,
            preserved_db_path,
        })
    }

    fn prune_old(&self) {
        let snaps = self.list_snapshots();
        for old in snaps.into_iter().skip(MAX_SNAPSHOTS) {
            let _ = std::fs::remove_dir_all(self.snapshots_dir().join(&old.id));
        }
    }
}

fn valid_id(id: &str) -> bool {
    id.starts_with("snap-")
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn backup(src: &Connection, dest: &Path) -> Result<(), UpdateError> {
    src.backup(MAIN_DB, dest, NO_PROGRESS)?;
    Ok(())
}

fn sha256_file(path: &Path) -> Result<String, std::io::Error> {
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut chunk = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut chunk)?;
        if n == 0 {
            break;
        }
        hasher.update(&chunk[..n]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn creates_lists_and_rolls_back_while_preserving_current_db() {
        let tmp = tempfile::tempdir().unwrap();
        let mgr = UpdateManager::new(tmp.path());

        let fake_bin = tmp.path().join("catbot-v2");
        let fake_db = tmp.path().join("catbot.db");
        std::fs::write(&fake_bin, b"old-binary-v1").unwrap();
        let db = Connection::open(&fake_db).unwrap();
        db.execute_batch(
            "PRAGMA journal_mode=WAL; PRAGMA wal_autocheckpoint=0;
            CREATE TABLE chats(message TEXT); INSERT INTO chats VALUES ('original');",
        )
        .unwrap();
        let message = |path: &Path| -> String {
            Connection::open(path)
                .unwrap()
                .query_row("SELECT message FROM chats", [], |r| r.get(0))
                .unwrap()
        };

        let snap = mgr
            .create_snapshot(
                "0.1.0-alpha.0",
                Some(&fake_bin),
                Some(&fake_db),
                "pre-upgrade",
            )
            .unwrap();
        assert!(snap.has_binary);
        assert!(snap.has_db);
        assert!(snap.binary_sha256.is_some());
        assert_eq!(mgr.list_snapshots().len(), 1);

        // Simulate upgrade changing binary & DB.
        std::fs::write(&fake_bin, b"new-binary-v2").unwrap();
        db.execute_batch("UPDATE chats SET message='today'")
            .unwrap();
        assert_eq!(
            message(&mgr.snapshots_dir().join(&snap.id).join("catbot.db")),
            "original"
        );
        drop(db);

        let res = mgr
            .rollback_to(&snap.id, Some(&fake_bin), true, Some(&fake_db))
            .unwrap();
        assert!(res.binary_restored);
        assert!(res.db_restored);
        assert_eq!(std::fs::read(&fake_bin).unwrap(), b"old-binary-v1");
        assert_eq!(message(&fake_db), "original");
        let aside = PathBuf::from(res.preserved_db_path.unwrap());
        assert_eq!(message(&aside), "today");

        let settled = mgr.mark_settled("0.1.0-alpha.0").unwrap();
        assert_eq!(settled.version, "0.1.0-alpha.0");
        assert!(mgr.settled().is_some());
    }

    #[test]
    fn a_truncated_snapshot_cannot_erase_an_existing_database() {
        let tmp = tempfile::tempdir().unwrap();
        let mgr = UpdateManager::new(tmp.path());
        let path = tmp.path().join("catbot_v2.db");
        Connection::open(&path)
            .unwrap()
            .execute_batch("CREATE TABLE chats(id INTEGER); INSERT INTO chats VALUES(42);")
            .unwrap();
        let snap = mgr.create_snapshot("v1", None, Some(&path), "").unwrap();
        std::fs::write(mgr.snapshots_dir().join(&snap.id).join("catbot.db"), []).unwrap();
        assert!(mgr.rollback_to(&snap.id, None, true, Some(&path)).is_err());
        let id: i64 = Connection::open(path)
            .unwrap()
            .query_row("SELECT id FROM chats", [], |r| r.get(0))
            .unwrap();
        assert_eq!(id, 42);
    }

    #[test]
    fn damaged_binary_does_not_replace_the_current_executable() {
        let tmp = tempfile::tempdir().unwrap();
        let mgr = UpdateManager::new(tmp.path());
        let app = tmp.path().join("app");
        std::fs::write(&app, b"current").unwrap();
        let snap = mgr.create_snapshot("v1", Some(&app), None, "").unwrap();
        std::fs::write(
            mgr.snapshots_dir().join(&snap.id).join("catbot-v2.bin"),
            b"incomplete",
        )
        .unwrap();
        assert!(mgr.rollback_to(&snap.id, Some(&app), false, None).is_err());
        assert_eq!(std::fs::read(app).unwrap(), b"current");
    }

    #[test]
    fn a_failed_backup_does_not_publish_or_prune_snapshots() {
        let tmp = tempfile::tempdir().unwrap();
        let mgr = UpdateManager::new(tmp.path());
        for _ in 0..=MAX_SNAPSHOTS {
            mgr.create_snapshot("v1", None, None, "test").unwrap();
        }
        assert!(
            mgr.create_snapshot("v2", None, Some(&tmp.path().join("absent")), "")
                .is_err()
        );
        assert_eq!(mgr.list_snapshots().len(), MAX_SNAPSHOTS);
        assert_eq!(
            mgr.snapshots_dir().read_dir().unwrap().count(),
            MAX_SNAPSHOTS
        );
    }
}
