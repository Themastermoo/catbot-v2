//! Updates & Rollback Brick (`update.manager/v1`).
//!
//! Stores versioned snapshots of the running binary and SQLite database before upgrades so the
//! user can roll back safely without losing today's chats (which are set aside beside the backup).

use std::fmt::Write as _;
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
        std::fs::write(self.root.join("settled.json"), serde_json::to_vec_pretty(&st)?)?;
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
                let manifest = entry.path().join("manifest.json");
                if let Ok(raw) = std::fs::read_to_string(&manifest)
                    && let Ok(snap) = serde_json::from_str::<UpdateSnapshot>(&raw)
                {
                    items.push(snap);
                }
            }
        }
        items.sort_by(|a, b| b.created_at.cmp(&a.created_at));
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
        let id = format!("snap-{}", now.format("%Y%m%d-%H%M%S-%3f"));
        let snap_dir = self.snapshots_dir().join(&id);
        std::fs::create_dir_all(&snap_dir)?;

        let mut has_binary = false;
        let mut binary_sha256 = None;
        if let Some(bin) = binary_path
            && bin.is_file()
        {
            let dest = snap_dir.join("catbot-v2.bin");
            std::fs::copy(bin, &dest)?;
            binary_sha256 = sha256_file(&dest).ok();
            has_binary = true;
        }

        let mut has_db = false;
        if let Some(db) = db_path
            && db.is_file()
        {
            std::fs::copy(db, snap_dir.join("catbot.db"))?;
            has_db = true;
        }

        let snap = UpdateSnapshot {
            id: id.clone(),
            version: version.to_string(),
            note: note.trim().to_string(),
            created_at: now.to_rfc3339(),
            has_binary,
            has_db,
            binary_sha256,
        };
        std::fs::write(snap_dir.join("manifest.json"), serde_json::to_vec_pretty(&snap)?)?;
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
        if snapshot_id.contains('/') || snapshot_id.contains('\\') || snapshot_id.contains("..") {
            return Err(UpdateError::InvalidId(snapshot_id.into()));
        }
        let snap_dir = self.snapshots_dir().join(snapshot_id);
        let manifest_path = snap_dir.join("manifest.json");
        if !manifest_path.is_file() {
            return Err(UpdateError::SnapshotNotFound(snapshot_id.into()));
        }
        let snap: UpdateSnapshot = serde_json::from_str(&std::fs::read_to_string(&manifest_path)?)?;

        let mut binary_restored = false;
        let saved_bin = snap_dir.join("catbot-v2.bin");
        if let Some(dst) = target_binary
            && saved_bin.is_file()
        {
            if let Some(parent) = dst.parent() {
                std::fs::create_dir_all(parent)?;
            }
            let tmp = dst.with_extension("rollback.tmp");
            std::fs::copy(&saved_bin, &tmp)?;
            std::fs::rename(&tmp, dst)?;
            binary_restored = true;
        }

        let mut db_restored = false;
        let mut preserved_db_path = None;
        let saved_db = snap_dir.join("catbot.db");
        if restore_db
            && let Some(dst_db) = target_db
            && saved_db.is_file()
        {
            if dst_db.is_file() {
                let aside = dst_db.with_file_name(format!(
                    "catbot-before-rollback-{}.db",
                    Utc::now().format("%Y%m%d-%H%M%S")
                ));
                std::fs::copy(dst_db, &aside)?;
                preserved_db_path = Some(aside.display().to_string());
            }
            std::fs::copy(&saved_db, dst_db)?;
            db_restored = true;
        }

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

fn sha256_file(path: &Path) -> Result<String, std::io::Error> {
    let bytes = std::fs::read(path)?;
    let mut hasher = Sha256::new();
    hasher.update(&bytes);
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(64);
    for b in digest {
        let _ = write!(&mut hex, "{b:02x}");
    }
    Ok(hex)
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
        std::fs::write(&fake_db, b"old-db-v1").unwrap();

        let snap = mgr
            .create_snapshot("0.1.0-alpha.0", Some(&fake_bin), Some(&fake_db), "pre-upgrade")
            .unwrap();
        assert!(snap.has_binary);
        assert!(snap.has_db);
        assert!(snap.binary_sha256.is_some());
        assert_eq!(mgr.list_snapshots().len(), 1);

        // Simulate upgrade changing binary & DB.
        std::fs::write(&fake_bin, b"new-binary-v2").unwrap();
        std::fs::write(&fake_db, b"today-chats-v2").unwrap();

        let res = mgr
            .rollback_to(&snap.id, Some(&fake_bin), true, Some(&fake_db))
            .unwrap();
        assert!(res.binary_restored);
        assert!(res.db_restored);
        assert_eq!(std::fs::read(&fake_bin).unwrap(), b"old-binary-v1");
        assert_eq!(std::fs::read(&fake_db).unwrap(), b"old-db-v1");
        let aside = PathBuf::from(res.preserved_db_path.unwrap());
        assert_eq!(std::fs::read(&aside).unwrap(), b"today-chats-v2");

        let settled = mgr.mark_settled("0.1.0-alpha.0").unwrap();
        assert_eq!(settled.version, "0.1.0-alpha.0");
        assert!(mgr.settled().is_some());
    }
}
