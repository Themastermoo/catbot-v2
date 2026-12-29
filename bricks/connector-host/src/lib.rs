//! Out-of-Process Expansion Host & Cross-Studio Asset Bus (`expansion.v2`, `asset.exchange/v1`).
//!
//! Manages out-of-process Studios (Catbot Studio V2 AGPL-3.0, future 3D/CAD Studios) over loopback:
//! - Validates V1 and V2 `expansion.toml` manifests and switches off semver-incompatible ones.
//! - Issues hashed loopback tokens (`x-catbot-expansion-token`) with instant revocation.
//! - Brokers `gpu.lease/v1` claims on behalf of authenticated expansions.
//! - Implements `AssetBusPort` backed by SQLite + SHA-256 verified file storage with cross-studio lineage.

use std::fmt::Write as _;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use asset_bus::{AssetBusPort, AssetError, AssetKind, AssetRecord, sha256_hex, validate_filename, verify_bytes};
use catbot_connector_sdk::ExpansionManifest;
use chrono::{DateTime, Utc};
use gpu_lease::{GpuLeaseError, GpuLeasePort, LeaseGrant, LeaseRequest};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sql_ledger::{SqlLedger, SqlMigration};
use thiserror::Error;
use uuid::Uuid;

pub const SQL_BLOCK_ID: &str = "connector";

pub fn migrations() -> Vec<SqlMigration> {
    vec![SqlMigration {
        block_id: SQL_BLOCK_ID.into(),
        revision: 1,
        description: "create expansions_registry, expansion_tokens, and asset_catalog tables".into(),
        sql: "CREATE TABLE IF NOT EXISTS expansions_registry (
                  expansion_id TEXT PRIMARY KEY,
                  name TEXT NOT NULL,
                  version TEXT NOT NULL,
                  licence TEXT NOT NULL,
                  works_with TEXT NOT NULL,
                  engine TEXT,
                  enabled INTEGER NOT NULL DEFAULT 1,
                  gpu_lease_cap INTEGER NOT NULL DEFAULT 0,
                  asset_bus_cap INTEGER NOT NULL DEFAULT 0,
                  registered_at TEXT NOT NULL
              );
              CREATE TABLE IF NOT EXISTS expansion_tokens (
                  expansion_id TEXT PRIMARY KEY REFERENCES expansions_registry(expansion_id) ON DELETE CASCADE,
                  token_hash TEXT NOT NULL,
                  active INTEGER NOT NULL DEFAULT 1,
                  issued_at TEXT NOT NULL
              );
              CREATE TABLE IF NOT EXISTS asset_catalog (
                  asset_id TEXT PRIMARY KEY,
                  kind TEXT NOT NULL,
                  filename TEXT NOT NULL,
                  mime_type TEXT NOT NULL,
                  size_bytes INTEGER NOT NULL,
                  sha256_hex TEXT NOT NULL,
                  producer_id TEXT NOT NULL,
                  parent_asset_id TEXT,
                  created_at TEXT NOT NULL
              );
              CREATE INDEX IF NOT EXISTS idx_asset_catalog_producer
                  ON asset_catalog(producer_id, created_at);"
            .into(),
    }]
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegisteredExpansion {
    pub id: String,
    pub name: String,
    pub version: String,
    pub licence: String,
    pub enabled: bool,
    pub gpu_lease: bool,
    pub asset_bus: bool,
}

#[derive(Debug, Error)]
pub enum ConnectorError {
    #[error("manifest error: {0}")]
    Manifest(#[from] catbot_connector_sdk::ManifestError),
    #[error("expansion '{id}' does not match running Catbot version '{catbot_version}'")]
    IncompatibleVersion { id: String, catbot_version: String },
    #[error("invalid or revoked expansion token")]
    Unauthorized,
    #[error("expansion '{0}' does not declare capability '{1}'")]
    CapabilityDenied(String, &'static str),
    #[error("gpu lease error: {0}")]
    GpuLease(#[from] GpuLeaseError),
    #[error("asset error: {0}")]
    Asset(#[from] AssetError),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("database error: {0}")]
    Db(String),
}

/// Persistent expansion registry, token gate, GPU lease broker, and Asset Bus store.
pub struct ConnectorHost {
    ledger: Arc<Mutex<SqlLedger>>,
    gpu_broker: Arc<dyn GpuLeasePort>,
    assets_dir: PathBuf,
    catbot_version: String,
}

impl ConnectorHost {
    pub fn new(
        ledger: Arc<Mutex<SqlLedger>>,
        gpu_broker: Arc<dyn GpuLeasePort>,
        assets_dir: PathBuf,
        catbot_version: String,
    ) -> Result<Self, sql_ledger::LedgerError> {
        ledger.lock().unwrap().apply_migrations(&migrations())?;
        let _ = std::fs::create_dir_all(&assets_dir);
        Ok(Self {
            ledger,
            gpu_broker,
            assets_dir,
            catbot_version,
        })
    }

    /// Registers an expansion from its `expansion.toml` and returns a freshly minted loopback token.
    pub fn register_manifest(
        &self,
        manifest_toml: &str,
    ) -> Result<(RegisteredExpansion, String), ConnectorError> {
        let m = ExpansionManifest::parse(manifest_toml)?;
        let compatible = m.fits(&self.catbot_version);
        let now = Utc::now().to_rfc3339();

        let token = format!("cbx_{}", Uuid::new_v4().simple());
        let token_hash = hash_token(&token);

        {
            let guard = self.ledger.lock().unwrap();
            let conn = guard.connection();
            conn.execute(
                "INSERT OR REPLACE INTO expansions_registry (
                     expansion_id, name, version, licence, works_with, engine,
                     enabled, gpu_lease_cap, asset_bus_cap, registered_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                params![
                    m.id,
                    m.name,
                    m.version.to_string(),
                    m.licence,
                    m.works_with.to_string(),
                    m.engine,
                    i64::from(compatible),
                    i64::from(m.capabilities.gpu_lease),
                    i64::from(m.capabilities.asset_bus),
                    now
                ],
            )
            .map_err(|e| ConnectorError::Db(e.to_string()))?;

            conn.execute(
                "INSERT OR REPLACE INTO expansion_tokens (expansion_id, token_hash, active, issued_at)
                 VALUES (?1, ?2, ?3, ?4)",
                params![m.id, token_hash, i64::from(compatible), now],
            )
            .map_err(|e| ConnectorError::Db(e.to_string()))?;
        }

        if !compatible {
            return Err(ConnectorError::IncompatibleVersion {
                id: m.id,
                catbot_version: self.catbot_version.clone(),
            });
        }

        Ok((
            RegisteredExpansion {
                id: m.id,
                name: m.name,
                version: m.version.to_string(),
                licence: m.licence,
                enabled: true,
                gpu_lease: m.capabilities.gpu_lease,
                asset_bus: m.capabilities.asset_bus,
            },
            token,
        ))
    }

    /// Immediately revokes an expansion's token so subsequent GPU/asset calls fail closed.
    pub fn revoke_expansion(&self, expansion_id: &str) -> bool {
        let guard = self.ledger.lock().unwrap();
        let conn = guard.connection();
        let c1 = conn
            .execute(
                "UPDATE expansion_tokens SET active = 0 WHERE expansion_id = ?1",
                params![expansion_id],
            )
            .unwrap_or(0);
        let _ = conn.execute(
            "UPDATE expansions_registry SET enabled = 0 WHERE expansion_id = ?1",
            params![expansion_id],
        );
        c1 > 0
    }

    pub fn authenticate(&self, raw_token: &str) -> Result<RegisteredExpansion, ConnectorError> {
        let hash = hash_token(raw_token);
        let guard = self.ledger.lock().unwrap();
        let row = guard
            .connection()
            .query_row(
                "SELECT r.expansion_id, r.name, r.version, r.licence, r.enabled, r.gpu_lease_cap, r.asset_bus_cap
                 FROM expansion_tokens t
                 JOIN expansions_registry r ON r.expansion_id = t.expansion_id
                 WHERE t.token_hash = ?1 AND t.active = 1 AND r.enabled = 1",
                params![hash],
                |r| {
                    Ok(RegisteredExpansion {
                        id: r.get(0)?,
                        name: r.get(1)?,
                        version: r.get(2)?,
                        licence: r.get(3)?,
                        enabled: r.get::<_, i64>(4)? != 0,
                        gpu_lease: r.get::<_, i64>(5)? != 0,
                        asset_bus: r.get::<_, i64>(6)? != 0,
                    })
                },
            )
            .optional()
            .map_err(|e| ConnectorError::Db(e.to_string()))?;

        row.ok_or(ConnectorError::Unauthorized)
    }

    pub fn list_expansions(&self) -> Vec<RegisteredExpansion> {
        let guard = self.ledger.lock().unwrap();
        let mut out = Vec::new();
        if let Ok(mut stmt) = guard.connection().prepare(
            "SELECT expansion_id, name, version, licence, enabled, gpu_lease_cap, asset_bus_cap
             FROM expansions_registry ORDER BY expansion_id ASC",
        ) && let Ok(rows) = stmt.query_map([], |r| {
            Ok(RegisteredExpansion {
                id: r.get(0)?,
                name: r.get(1)?,
                version: r.get(2)?,
                licence: r.get(3)?,
                enabled: r.get::<_, i64>(4)? != 0,
                gpu_lease: r.get::<_, i64>(5)? != 0,
                asset_bus: r.get::<_, i64>(6)? != 0,
            })
        }) {
            for r in rows.flatten() {
                out.push(r);
            }
        }
        out
    }

    /// Brokers a GPU VRAM lease for an authenticated expansion declaring `gpu_lease = true`.
    pub fn acquire_gpu_lease(
        &self,
        raw_token: &str,
        purpose: String,
        preferred_gpu_id: Option<String>,
        vram_mb: u64,
        exclusive: bool,
    ) -> Result<LeaseGrant, ConnectorError> {
        let exp = self.authenticate(raw_token)?;
        if !exp.gpu_lease {
            return Err(ConnectorError::CapabilityDenied(exp.id, "gpu_lease"));
        }
        Ok(self.gpu_broker.acquire(LeaseRequest {
            holder: format!("expansion:{}", exp.id),
            purpose,
            preferred_gpu_id,
            vram_mb,
            exclusive,
        })?)
    }

    pub fn release_gpu_lease(&self, raw_token: &str, lease_id: Uuid) -> Result<(), ConnectorError> {
        let _ = self.authenticate(raw_token)?;
        Ok(self.gpu_broker.release(lease_id)?)
    }

    /// Publishes an artifact file onto the shared cross-studio Asset Bus with SHA-256 verification.
    pub fn publish_asset_bytes(
        &self,
        raw_token: &str,
        kind: AssetKind,
        filename: String,
        mime_type: String,
        bytes: &[u8],
        parent_asset_id: Option<Uuid>,
    ) -> Result<AssetRecord, ConnectorError> {
        let exp = self.authenticate(raw_token)?;
        if !exp.asset_bus {
            return Err(ConnectorError::CapabilityDenied(exp.id, "asset_bus"));
        }
        validate_filename(&filename)?;
        let asset_id = Uuid::new_v4();
        let rec = AssetRecord {
            asset_id,
            kind,
            filename: filename.clone(),
            mime_type,
            size_bytes: bytes.len() as u64,
            sha256_hex: sha256_hex(bytes),
            producer_id: exp.id,
            parent_asset_id,
            created_at: Utc::now(),
        };
        verify_bytes(&rec, bytes)?;

        let dir = self.assets_dir.join(asset_id.to_string());
        std::fs::create_dir_all(&dir)?;
        std::fs::write(dir.join(&filename), bytes)?;
        self.register(rec.clone())?;
        Ok(rec)
    }

    /// Stores a verified asset emitted by a trusted loopback expansion proxy call.
    pub fn store_asset_bytes(
        &self,
        producer_id: String,
        kind: AssetKind,
        filename: String,
        mime_type: String,
        bytes: &[u8],
        parent_asset_id: Option<Uuid>,
    ) -> Result<AssetRecord, ConnectorError> {
        validate_filename(&filename)?;
        let asset_id = Uuid::new_v4();
        let rec = AssetRecord {
            asset_id,
            kind,
            filename: filename.clone(),
            mime_type,
            size_bytes: bytes.len() as u64,
            sha256_hex: sha256_hex(bytes),
            producer_id,
            parent_asset_id,
            created_at: Utc::now(),
        };
        verify_bytes(&rec, bytes)?;
        let dir = self.assets_dir.join(asset_id.to_string());
        std::fs::create_dir_all(&dir)?;
        std::fs::write(dir.join(&filename), bytes)?;
        self.register(rec.clone())?;
        Ok(rec)
    }

    /// Reads an asset's raw bytes from disk after verifying its SHA-256 matches the catalog.
    pub fn read_asset_bytes(&self, asset_id: Uuid) -> Result<(AssetRecord, Vec<u8>), ConnectorError> {
        let rec = self.get(asset_id)?;
        let path = self.assets_dir.join(asset_id.to_string()).join(&rec.filename);
        let bytes = std::fs::read(&path)?;
        verify_bytes(&rec, &bytes)?;
        Ok((rec, bytes))
    }

    /// Removes an asset record from the catalog and deletes its stored blob directory from disk.
    pub fn delete_asset(&self, asset_id: Uuid) -> Result<AssetRecord, ConnectorError> {
        let rec = self.get(asset_id)?;
        {
            let guard = self.ledger.lock().unwrap();
            guard
                .connection()
                .execute(
                    "DELETE FROM asset_catalog WHERE asset_id = ?1",
                    params![asset_id.to_string()],
                )
                .map_err(|e| ConnectorError::Db(e.to_string()))?;
        }
        let dir = self.assets_dir.join(asset_id.to_string());
        if dir.exists() {
            let _ = std::fs::remove_dir_all(&dir);
        }
        Ok(rec)
    }

    pub fn list_assets(&self, limit: usize) -> Vec<AssetRecord> {
        let guard = self.ledger.lock().unwrap();
        let mut out = Vec::new();
        if let Ok(mut stmt) = guard.connection().prepare(
            "SELECT asset_id, kind, filename, mime_type, size_bytes, sha256_hex, producer_id, parent_asset_id, created_at
             FROM asset_catalog ORDER BY created_at DESC LIMIT ?1",
        ) && let Ok(rows) = stmt.query_map(params![limit as i64], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, i64>(4)?,
                r.get::<_, String>(5)?,
                r.get::<_, String>(6)?,
                r.get::<_, Option<String>>(7)?,
                r.get::<_, String>(8)?,
            ))
        }) {
            for (aid, kind_s, filename, mime_type, size, sha, producer_id, parent_s, c_at) in
                rows.flatten()
            {
                if let Ok(asset_id) = Uuid::parse_str(&aid) {
                    out.push(AssetRecord {
                        asset_id,
                        kind: str_to_kind(&kind_s),
                        filename,
                        mime_type,
                        size_bytes: size.max(0) as u64,
                        sha256_hex: sha,
                        producer_id,
                        parent_asset_id: parent_s.and_then(|s| Uuid::parse_str(&s).ok()),
                        created_at: parse_dt(&c_at),
                    });
                }
            }
        }
        out
    }

    /// Lists all PDF assets newest-first without being truncated by non-PDF image uploads.
    pub fn list_pdf_assets(&self, limit: usize) -> Vec<AssetRecord> {
        let guard = self.ledger.lock().unwrap();
        let mut out = Vec::new();
        if let Ok(mut stmt) = guard.connection().prepare(
            "SELECT asset_id, kind, filename, mime_type, size_bytes, sha256_hex, producer_id, parent_asset_id, created_at
             FROM asset_catalog
             WHERE lower(mime_type) = 'application/pdf'
                OR (lower(filename) LIKE '%.pdf' AND lower(mime_type) != 'text/html')
             ORDER BY created_at DESC LIMIT ?1",
        ) && let Ok(rows) = stmt.query_map(params![limit as i64], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, i64>(4)?,
                r.get::<_, String>(5)?,
                r.get::<_, String>(6)?,
                r.get::<_, Option<String>>(7)?,
                r.get::<_, String>(8)?,
            ))
        }) {
            for (aid, kind_s, filename, mime_type, size, sha, producer_id, parent_s, c_at) in
                rows.flatten()
            {
                if let Ok(asset_id) = Uuid::parse_str(&aid) {
                    out.push(AssetRecord {
                        asset_id,
                        kind: str_to_kind(&kind_s),
                        filename,
                        mime_type,
                        size_bytes: size.max(0) as u64,
                        sha256_hex: sha,
                        producer_id,
                        parent_asset_id: parent_s.and_then(|s| Uuid::parse_str(&s).ok()),
                        created_at: parse_dt(&c_at),
                    });
                }
            }
        }
        out
    }
}

impl AssetBusPort for ConnectorHost {
    fn register(&self, record: AssetRecord) -> Result<(), AssetError> {
        validate_filename(&record.filename)?;
        let guard = self.ledger.lock().unwrap();
        guard
            .connection()
            .execute(
                "INSERT INTO asset_catalog (
                     asset_id, kind, filename, mime_type, size_bytes, sha256_hex,
                     producer_id, parent_asset_id, created_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                params![
                    record.asset_id.to_string(),
                    kind_to_str(record.kind),
                    record.filename,
                    record.mime_type,
                    record.size_bytes as i64,
                    record.sha256_hex,
                    record.producer_id,
                    record.parent_asset_id.map(|u| u.to_string()),
                    record.created_at.to_rfc3339()
                ],
            )
            .map_err(|_| AssetError::NotFound(record.asset_id))?;
        Ok(())
    }

    fn get(&self, asset_id: Uuid) -> Result<AssetRecord, AssetError> {
        let guard = self.ledger.lock().unwrap();
        let row = guard
            .connection()
            .query_row(
                "SELECT kind, filename, mime_type, size_bytes, sha256_hex, producer_id, parent_asset_id, created_at
                 FROM asset_catalog WHERE asset_id = ?1",
                params![asset_id.to_string()],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, i64>(3)?,
                        r.get::<_, String>(4)?,
                        r.get::<_, String>(5)?,
                        r.get::<_, Option<String>>(6)?,
                        r.get::<_, String>(7)?,
                    ))
                },
            )
            .optional()
            .map_err(|_| AssetError::NotFound(asset_id))?
            .ok_or(AssetError::NotFound(asset_id))?;

        Ok(AssetRecord {
            asset_id,
            kind: str_to_kind(&row.0),
            filename: row.1,
            mime_type: row.2,
            size_bytes: row.3.max(0) as u64,
            sha256_hex: row.4,
            producer_id: row.5,
            parent_asset_id: row.6.and_then(|s| Uuid::parse_str(&s).ok()),
            created_at: parse_dt(&row.7),
        })
    }
}

fn hash_token(raw: &str) -> String {
    let digest = Sha256::digest(raw.as_bytes());
    let mut out = String::with_capacity(64);
    for b in digest {
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

fn kind_to_str(k: AssetKind) -> &'static str {
    match k {
        AssetKind::Image => "image",
        AssetKind::Audio => "audio",
        AssetKind::Video => "video",
        AssetKind::Mesh3d => "mesh_3d",
        AssetKind::CadModel => "cad_model",
        AssetKind::WorkflowGraph => "workflow_graph",
        AssetKind::Document => "document",
    }
}

fn str_to_kind(s: &str) -> AssetKind {
    match s {
        "image" => AssetKind::Image,
        "audio" => AssetKind::Audio,
        "video" => AssetKind::Video,
        "mesh_3d" => AssetKind::Mesh3d,
        "cad_model" => AssetKind::CadModel,
        "workflow_graph" => AssetKind::WorkflowGraph,
        _ => AssetKind::Document,
    }
}

fn parse_dt(s: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(s)
        .map(|d| d.with_timezone(&Utc))
        .unwrap_or_else(|_| Utc::now())
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpu_lease::{GpuDevice, GpuVendor, InMemoryGpuBroker};

    #[test]
    fn brokers_studio_gpu_lease_cross_studio_asset_lineage_and_revocation() {
        let tmp = tempfile::tempdir().unwrap();
        let ledger = Arc::new(Mutex::new(SqlLedger::open_in_memory().unwrap()));
        let broker: Arc<dyn GpuLeasePort> = Arc::new(InMemoryGpuBroker::new(vec![GpuDevice {
            id: "amd-0".into(),
            vendor: GpuVendor::Amd,
            name: "AMD 16GB".into(),
            total_vram_mb: 16384,
            reserved_headroom_mb: 1638,
        }]));
        let host = ConnectorHost::new(
            ledger,
            Arc::clone(&broker),
            tmp.path().join("assets"),
            "0.1.0-alpha.0".into(),
        )
        .unwrap();

        let studio_toml = r#"
            id = "studio"
            name = "Catbot Studio V2"
            version = "0.2.0"
            licence = "AGPL-3.0-or-later"
            works_with = ">=0.1.0-alpha.0, <1.0.0"
            engine = "studio-engine"

            [capabilities]
            gpu_lease = true
            asset_bus = true
        "#;
        let cad_toml = r#"
            id = "cad-studio"
            name = "Catbot CAD Studio"
            version = "0.1.0"
            licence = "LGPL-2.1-or-later"
            works_with = ">=0.1.0-alpha.0, <1.0.0"
            engine = "cad-engine"

            [capabilities]
            asset_bus = true
        "#;

        let (_studio, studio_tok) = host.register_manifest(studio_toml).unwrap();
        let (_cad, cad_tok) = host.register_manifest(cad_toml).unwrap();

        // Studio acquires exclusive 16 GB AMD GPU lease and publishes concept art image.
        let lease = host
            .acquire_gpu_lease(&studio_tok, "comfyui-concept".into(), Some("amd-0".into()), 12288, true)
            .unwrap();
        let concept = host
            .publish_asset_bytes(
                &studio_tok,
                AssetKind::Image,
                "concept_01.png".into(),
                "image/png".into(),
                b"png-image-bytes",
                None,
            )
            .unwrap();
        host.release_gpu_lease(&studio_tok, lease.lease_id).unwrap();

        // CAD Studio chains a parametric part directly referencing the concept art parent_asset_id.
        let part = host
            .publish_asset_bytes(
                &cad_tok,
                AssetKind::CadModel,
                "housing.step".into(),
                "model/step".into(),
                b"ISO-10303-21;",
                Some(concept.asset_id),
            )
            .unwrap();
        assert_eq!(part.parent_asset_id, Some(concept.asset_id));
        assert_eq!(host.list_assets(10).len(), 2);

        // Revoking Studio's token denies further GPU leases immediately.
        assert!(host.revoke_expansion("studio"));
        let denied = host.acquire_gpu_lease(&studio_tok, "retry".into(), None, 1024, false);
        assert!(matches!(denied, Err(ConnectorError::Unauthorized)));
    }
}
