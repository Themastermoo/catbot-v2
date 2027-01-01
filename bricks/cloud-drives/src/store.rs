//! SQLite persistence and domain types for `cloud-drives` (`cloud.drives/v1`).

use std::sync::{Arc, Mutex};

use chrono::Utc;
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use sql_ledger::{SqlLedger, SqlMigration};
use thiserror::Error;
use uuid::Uuid;

pub const SQL_BLOCK_ID: &str = "cloud_drives";

pub fn migrations() -> Vec<SqlMigration> {
    vec![SqlMigration {
        block_id: SQL_BLOCK_ID.into(),
        revision: 1,
        description: "create cloud_drive_accounts table for Google Drive, Proton Drive, and OneDrive".into(),
        sql: "CREATE TABLE IF NOT EXISTS cloud_drive_accounts (
                  account_id TEXT PRIMARY KEY,
                  provider TEXT NOT NULL,
                  label TEXT NOT NULL,
                  mode TEXT NOT NULL,
                  access_mode TEXT NOT NULL DEFAULT 'read',
                  config_json TEXT NOT NULL DEFAULT '{}',
                  enabled INTEGER NOT NULL DEFAULT 1,
                  created_at TEXT NOT NULL,
                  updated_at TEXT NOT NULL
              );
              CREATE INDEX IF NOT EXISTS idx_cloud_drive_provider
                  ON cloud_drive_accounts(provider, updated_at DESC);"
            .into(),
    }]
}

#[derive(Debug, Error)]
pub enum CloudDriveError {
    #[error("cloud drive not found: {0}")]
    NotFound(String),
    #[error("invalid configuration: {0}")]
    InvalidConfig(String),
    #[error("write refused: this drive is connected in read-only mode")]
    ReadOnly,
    #[error("authentication required: {0}")]
    Auth(String),
    #[error("provider error: {0}")]
    Provider(String),
    #[error("database error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("i/o error: {0}")]
    Io(#[from] std::io::Error),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CloudProvider {
    GoogleDrive,
    ProtonDrive,
    OneDrive,
}

impl CloudProvider {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::GoogleDrive => "google_drive",
            Self::ProtonDrive => "proton_drive",
            Self::OneDrive => "onedrive",
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            Self::GoogleDrive => "Google Drive",
            Self::ProtonDrive => "Proton Drive",
            Self::OneDrive => "OneDrive",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, CloudDriveError> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "google_drive" | "google" | "gdrive" | "drive" => Ok(Self::GoogleDrive),
            "proton_drive" | "proton" | "protondrive" => Ok(Self::ProtonDrive),
            "onedrive" | "one_drive" | "microsoft" => Ok(Self::OneDrive),
            other => Err(CloudDriveError::InvalidConfig(format!(
                "unknown cloud provider '{other}' (expected google_drive, proton_drive, or onedrive)"
            ))),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConnectionMode {
    Oauth,
    Rclone,
    SyncFolder,
}

impl ConnectionMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Oauth => "oauth",
            Self::Rclone => "rclone",
            Self::SyncFolder => "sync_folder",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, CloudDriveError> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "oauth" | "api" => Ok(Self::Oauth),
            "rclone" => Ok(Self::Rclone),
            "sync_folder" | "folder" | "local" => Ok(Self::SyncFolder),
            other => Err(CloudDriveError::InvalidConfig(format!(
                "unknown connection mode '{other}'"
            ))),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AccessMode {
    #[default]
    Read,
    Write,
}

impl AccessMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Write => "write",
        }
    }

    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "write" | "read_write" | "rw" => Self::Write,
            _ => Self::Read,
        }
    }
}

/// Non-secret connection metadata stored in SQLite (tokens & client secrets live in `KeyStorePort`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AccountConfig {
    #[serde(default)]
    pub local_path: Option<String>,
    #[serde(default)]
    pub remote_name: Option<String>,
    #[serde(default)]
    pub client_id: Option<String>,
    #[serde(default)]
    pub account_email: Option<String>,
    #[serde(default)]
    pub tenant_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CloudAccount {
    pub account_id: Uuid,
    pub provider: CloudProvider,
    pub label: String,
    pub mode: ConnectionMode,
    pub access_mode: AccessMode,
    pub config: AccountConfig,
    pub enabled: bool,
    pub signed_in: bool,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CloudEntry {
    pub id: String,
    pub name: String,
    pub path: String,
    pub is_folder: bool,
    pub size_bytes: Option<u64>,
    pub modified_at: Option<String>,
    pub mime_type: Option<String>,
    pub web_url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DetectedDrive {
    pub provider: CloudProvider,
    pub mode: ConnectionMode,
    pub label: String,
    pub target: String,
    pub detail: String,
}

pub struct CloudDriveStore {
    ledger: Arc<Mutex<SqlLedger>>,
}

impl CloudDriveStore {
    pub fn new(ledger: Arc<Mutex<SqlLedger>>) -> Result<Self, CloudDriveError> {
        {
            let mut guard = ledger.lock().unwrap();
            guard
                .apply_migrations(&migrations())
                .map_err(|e| CloudDriveError::Provider(format!("migration failed: {e}")))?;
        }
        Ok(Self { ledger })
    }

    pub fn list(&self) -> Result<Vec<CloudAccount>, CloudDriveError> {
        let guard = self.ledger.lock().unwrap();
        let mut stmt = guard.connection().prepare(
            "SELECT account_id, provider, label, mode, access_mode, config_json, enabled, created_at, updated_at
             FROM cloud_drive_accounts
             ORDER BY provider ASC, label COLLATE NOCASE ASC",
        )?;
        let rows = stmt.query_map([], map_row)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn get(&self, id: Uuid) -> Result<CloudAccount, CloudDriveError> {
        let guard = self.ledger.lock().unwrap();
        guard
            .connection()
            .query_row(
                "SELECT account_id, provider, label, mode, access_mode, config_json, enabled, created_at, updated_at
                 FROM cloud_drive_accounts WHERE account_id = ?1",
                params![id.to_string()],
                map_row,
            )
            .optional()?
            .ok_or_else(|| CloudDriveError::NotFound(id.to_string()))
    }

    pub fn save(&self, acct: &CloudAccount) -> Result<(), CloudDriveError> {
        let cfg = serde_json::to_string(&acct.config).unwrap_or_else(|_| "{}".into());
        let now = Utc::now().to_rfc3339();
        let created = if acct.created_at.is_empty() {
            now.clone()
        } else {
            acct.created_at.clone()
        };
        let guard = self.ledger.lock().unwrap();
        guard.connection().execute(
            "INSERT INTO cloud_drive_accounts
             (account_id, provider, label, mode, access_mode, config_json, enabled, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT(account_id) DO UPDATE SET
               label = excluded.label,
               mode = excluded.mode,
               access_mode = excluded.access_mode,
               config_json = excluded.config_json,
               enabled = excluded.enabled,
               updated_at = excluded.updated_at",
            params![
                acct.account_id.to_string(),
                acct.provider.as_str(),
                acct.label,
                acct.mode.as_str(),
                acct.access_mode.as_str(),
                cfg,
                if acct.enabled { 1i64 } else { 0i64 },
                created,
                now
            ],
        )?;
        Ok(())
    }

    pub fn delete(&self, id: Uuid) -> Result<bool, CloudDriveError> {
        let guard = self.ledger.lock().unwrap();
        let n = guard.connection().execute(
            "DELETE FROM cloud_drive_accounts WHERE account_id = ?1",
            params![id.to_string()],
        )?;
        Ok(n > 0)
    }
}

fn map_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<CloudAccount> {
    let id_str: String = r.get(0)?;
    let prov_str: String = r.get(1)?;
    let mode_str: String = r.get(3)?;
    let acc_str: String = r.get(4)?;
    let cfg_str: String = r.get(5)?;
    Ok(CloudAccount {
        account_id: Uuid::parse_str(&id_str).unwrap_or_else(|_| Uuid::nil()),
        provider: CloudProvider::parse(&prov_str).unwrap_or(CloudProvider::GoogleDrive),
        label: r.get(2)?,
        mode: ConnectionMode::parse(&mode_str).unwrap_or(ConnectionMode::SyncFolder),
        access_mode: AccessMode::parse(&acc_str),
        config: serde_json::from_str(&cfg_str).unwrap_or_default(),
        enabled: r.get::<_, i64>(6)? != 0,
        signed_in: false,
        created_at: r.get(7)?,
        updated_at: r.get(8)?,
    })
}
