//! Shared cross-studio asset exchange contract (`asset.exchange/v1`).
//!
//! Enables verified artifact hand-offs (images, audio, 3D meshes, CAD parts, ComfyUI workflows)
//! between Catbot chats, Catbot Studio V2, and future 3D/CAD Studios.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use thiserror::Error;
use uuid::Uuid;

pub const CONTRACT: &str = "asset.exchange/v1";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AssetKind {
    Image,
    Audio,
    Video,
    Mesh3d,
    CadModel,
    WorkflowGraph,
    Document,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AssetRecord {
    pub asset_id: Uuid,
    pub kind: AssetKind,
    pub filename: String,
    pub mime_type: String,
    pub size_bytes: u64,
    pub sha256_hex: String,
    pub producer_id: String,
    pub parent_asset_id: Option<Uuid>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum AssetError {
    #[error("unsafe filename '{0}': must be a single path segment without traversal")]
    UnsafeFilename(String),
    #[error("sha256 mismatch: expected {expected}, got {actual}")]
    ChecksumMismatch { expected: String, actual: String },
    #[error("asset '{0}' not found")]
    NotFound(Uuid),
}

/// Computes lowercase hex SHA-256 digest of bytes.
pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let digest = hasher.finalize();
    let mut out = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

pub fn validate_filename(name: &str) -> Result<(), AssetError> {
    if name.is_empty()
        || name.len() > 180
        || name.contains('/')
        || name.contains('\\')
        || name.contains("..")
        || name.starts_with('.')
    {
        return Err(AssetError::UnsafeFilename(name.to_string()));
    }
    Ok(())
}

pub fn verify_bytes(record: &AssetRecord, bytes: &[u8]) -> Result<(), AssetError> {
    let actual = sha256_hex(bytes);
    if actual != record.sha256_hex {
        return Err(AssetError::ChecksumMismatch {
            expected: record.sha256_hex.clone(),
            actual,
        });
    }
    Ok(())
}

pub trait AssetBusPort: Send + Sync {
    fn register(&self, record: AssetRecord) -> Result<(), AssetError>;
    fn get(&self, asset_id: Uuid) -> Result<AssetRecord, AssetError>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verifies_checksum_and_blocks_path_traversal() {
        assert!(validate_filename("../secret.png").is_err());
        assert!(validate_filename("concept_v1.png").is_ok());

        let payload = b"fake-png-bytes";
        let rec = AssetRecord {
            asset_id: Uuid::new_v4(),
            kind: AssetKind::Image,
            filename: "concept_v1.png".into(),
            mime_type: "image/png".into(),
            size_bytes: payload.len() as u64,
            sha256_hex: sha256_hex(payload),
            producer_id: "studio".into(),
            parent_asset_id: None,
            created_at: Utc::now(),
        };
        assert!(verify_bytes(&rec, payload).is_ok());
        assert!(matches!(
            verify_bytes(&rec, b"tampered"),
            Err(AssetError::ChecksumMismatch { .. })
        ));
    }
}
