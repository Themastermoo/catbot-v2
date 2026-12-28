//! Paired-Device Remote Door Brick (`remote.door/v1`).
//!
//! Designed for `127.0.0.1:8789` behind Tailscale Funnel:
//! - Issues 10-minute, 5-attempt, single-use pairing codes.
//! - Stores only SHA-256 hashes of paired device bearer keys.
//! - Unpairing revokes a device immediately.
//! - Deduplicates retried mutating writes via client `operation_id` UUIDs.

use std::fmt::Write as _;
use std::sync::{Arc, Mutex};

use chrono::{DateTime, Duration, Utc};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sql_ledger::{SqlLedger, SqlMigration};
use thiserror::Error;
use uuid::Uuid;

pub const CONTRACT: &str = "remote.door/v1";
pub const SQL_BLOCK_ID: &str = "remote";

pub fn migrations() -> Vec<SqlMigration> {
    vec![SqlMigration {
        block_id: SQL_BLOCK_ID.into(),
        revision: 1,
        description: "create remote_devices, remote_pairing_codes, and remote_operation_dedup tables"
            .into(),
        sql: "CREATE TABLE IF NOT EXISTS remote_devices (
                  device_id TEXT PRIMARY KEY,
                  name TEXT NOT NULL,
                  key_hash TEXT NOT NULL UNIQUE,
                  active INTEGER NOT NULL DEFAULT 1,
                  paired_at TEXT NOT NULL
              );
              CREATE TABLE IF NOT EXISTS remote_pairing_codes (
                  code TEXT PRIMARY KEY,
                  expires_at TEXT NOT NULL,
                  attempts_left INTEGER NOT NULL DEFAULT 5,
                  used INTEGER NOT NULL DEFAULT 0
              );
              CREATE TABLE IF NOT EXISTS remote_operation_dedup (
                  operation_id TEXT PRIMARY KEY,
                  device_id TEXT NOT NULL,
                  response_json TEXT NOT NULL,
                  recorded_at TEXT NOT NULL
              );"
            .into(),
    }]
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairedDevice {
    pub device_id: Uuid,
    pub name: String,
    pub active: bool,
    pub paired_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairingCode {
    pub code: String,
    pub expires_at: DateTime<Utc>,
    pub attempts_left: u32,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum RemoteDoorError {
    #[error("invalid or expired pairing code")]
    InvalidPairingCode,
    #[error("pairing code exceeded maximum attempts")]
    PairingLocked,
    #[error("unauthorized or revoked device key")]
    Unauthorized,
    #[error("database error: {0}")]
    Db(String),
}

/// Persistent SQLite-backed paired-device authentication and idempotency manager.
pub struct SqliteRemoteDoor {
    ledger: Arc<Mutex<SqlLedger>>,
}

impl SqliteRemoteDoor {
    pub fn new(ledger: Arc<Mutex<SqlLedger>>) -> Result<Self, sql_ledger::LedgerError> {
        ledger.lock().unwrap().apply_migrations(&migrations())?;
        Ok(Self { ledger })
    }

    /// Generates a 10-minute, 5-attempt, single-use pairing code (`REQ-CORE-034`).
    pub fn create_pairing_code(&self) -> Result<PairingCode, RemoteDoorError> {
        let raw = Uuid::new_v4().simple().to_string();
        let code = format!("{}-{}", raw[0..4].to_uppercase(), raw[4..8].to_uppercase());
        let expires_at = Utc::now() + Duration::minutes(10);
        let guard = self.ledger.lock().unwrap();
        guard
            .connection()
            .execute(
                "INSERT INTO remote_pairing_codes (code, expires_at, attempts_left, used)
                 VALUES (?1, ?2, 5, 0)",
                params![code, expires_at.to_rfc3339()],
            )
            .map_err(|e| RemoteDoorError::Db(e.to_string()))?;
        Ok(PairingCode {
            code,
            expires_at,
            attempts_left: 5,
        })
    }

    /// Trades a valid pairing code for a newly minted bearer key (storing only its SHA-256 hash).
    pub fn exchange_pairing_code(
        &self,
        code: &str,
        device_name: &str,
    ) -> Result<(PairedDevice, String), RemoteDoorError> {
        let now = Utc::now();
        let mut guard = self.ledger.lock().unwrap();
        let tx = guard
            .connection_mut()
            .transaction()
            .map_err(|e| RemoteDoorError::Db(e.to_string()))?;

        let row: Option<(String, i64, i64)> = tx
            .query_row(
                "SELECT expires_at, attempts_left, used FROM remote_pairing_codes WHERE code = ?1",
                params![code.trim().to_uppercase()],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
            .map_err(|e| RemoteDoorError::Db(e.to_string()))?;

        let Some((exp_s, attempts_left, used)) = row else {
            return Err(RemoteDoorError::InvalidPairingCode);
        };
        if used != 0 {
            return Err(RemoteDoorError::InvalidPairingCode);
        }
        if attempts_left <= 0 {
            return Err(RemoteDoorError::PairingLocked);
        }
        let exp = DateTime::parse_from_rfc3339(&exp_s)
            .map(|d| d.with_timezone(&Utc))
            .unwrap_or(now);
        if now > exp {
            return Err(RemoteDoorError::InvalidPairingCode);
        }

        let clean_name = device_name.trim();
        if clean_name.is_empty() {
            let _ = tx.execute(
                "UPDATE remote_pairing_codes SET attempts_left = attempts_left - 1 WHERE code = ?1",
                params![code.trim().to_uppercase()],
            );
            let _ = tx.commit();
            return Err(RemoteDoorError::InvalidPairingCode);
        }

        tx.execute(
            "UPDATE remote_pairing_codes SET used = 1, attempts_left = 0 WHERE code = ?1",
            params![code.trim().to_uppercase()],
        )
        .map_err(|e| RemoteDoorError::Db(e.to_string()))?;

        let device_id = Uuid::new_v4();
        let raw_key = format!("cbr_{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
        let key_hash = sha256_hex(raw_key.as_bytes());
        tx.execute(
            "INSERT INTO remote_devices (device_id, name, key_hash, active, paired_at)
             VALUES (?1, ?2, ?3, 1, ?4)",
            params![device_id.to_string(), clean_name, key_hash, now.to_rfc3339()],
        )
        .map_err(|e| RemoteDoorError::Db(e.to_string()))?;

        tx.commit().map_err(|e| RemoteDoorError::Db(e.to_string()))?;
        Ok((
            PairedDevice {
                device_id,
                name: clean_name.to_string(),
                active: true,
                paired_at: now,
            },
            raw_key,
        ))
    }

    pub fn verify_bearer(&self, raw_key: &str) -> Result<PairedDevice, RemoteDoorError> {
        let hash = sha256_hex(raw_key.as_bytes());
        let guard = self.ledger.lock().unwrap();
        let row = guard
            .connection()
            .query_row(
                "SELECT device_id, name, active, paired_at
                 FROM remote_devices WHERE key_hash = ?1 AND active = 1",
                params![hash],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, i64>(2)? != 0,
                        r.get::<_, String>(3)?,
                    ))
                },
            )
            .optional()
            .map_err(|e| RemoteDoorError::Db(e.to_string()))?
            .ok_or(RemoteDoorError::Unauthorized)?;

        let device_id = Uuid::parse_str(&row.0).map_err(|_| RemoteDoorError::Unauthorized)?;
        let paired_at = DateTime::parse_from_rfc3339(&row.3)
            .map(|d| d.with_timezone(&Utc))
            .unwrap_or_else(|_| Utc::now());
        Ok(PairedDevice {
            device_id,
            name: row.1,
            active: row.2,
            paired_at,
        })
    }

    /// Unpairs a device immediately so its bearer key stops working on the very next call.
    pub fn unpair_device(&self, device_id: Uuid) -> bool {
        let guard = self.ledger.lock().unwrap();
        guard
            .connection()
            .execute(
                "UPDATE remote_devices SET active = 0 WHERE device_id = ?1",
                params![device_id.to_string()],
            )
            .unwrap_or(0)
            > 0
    }

    pub fn list_devices(&self) -> Vec<PairedDevice> {
        let guard = self.ledger.lock().unwrap();
        let mut out = Vec::new();
        if let Ok(mut stmt) = guard.connection().prepare(
            "SELECT device_id, name, active, paired_at FROM remote_devices ORDER BY paired_at DESC",
        ) && let Ok(rows) = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, i64>(2)? != 0,
                r.get::<_, String>(3)?,
            ))
        }) {
            for (id_s, name, active, p_at) in rows.flatten() {
                if let Ok(device_id) = Uuid::parse_str(&id_s) {
                    let paired_at = DateTime::parse_from_rfc3339(&p_at)
                        .map(|d| d.with_timezone(&Utc))
                        .unwrap_or_else(|_| Utc::now());
                    out.push(PairedDevice {
                        device_id,
                        name,
                        active,
                        paired_at,
                    });
                }
            }
        }
        out
    }

    /// Checks or records a mutating `operation_id` so retries never duplicate messages/approvals.
    pub fn deduplicate_operation(
        &self,
        operation_id: Uuid,
        device_id: Uuid,
        response_json: &str,
    ) -> Result<Option<String>, RemoteDoorError> {
        let guard = self.ledger.lock().unwrap();
        let conn = guard.connection();
        let existing: Option<String> = conn
            .query_row(
                "SELECT response_json FROM remote_operation_dedup WHERE operation_id = ?1",
                params![operation_id.to_string()],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| RemoteDoorError::Db(e.to_string()))?;
        if existing.is_some() {
            return Ok(existing);
        }
        conn.execute(
            "INSERT INTO remote_operation_dedup (operation_id, device_id, response_json, recorded_at)
             VALUES (?1, ?2, ?3, ?4)",
            params![
                operation_id.to_string(),
                device_id.to_string(),
                response_json,
                Utc::now().to_rfc3339()
            ],
        )
        .map_err(|e| RemoteDoorError::Db(e.to_string()))?;
        Ok(None)
    }

    /// The answer to an operation that [`deduplicate_operation`](Self::deduplicate_operation)
    /// recorded before its answer was known. None: it came to nothing, so it may be sent again.
    pub fn finish_operation(&self, operation_id: Uuid, response_json: Option<&str>) {
        let guard = self.ledger.lock().unwrap();
        let id = operation_id.to_string();
        let _ = match response_json {
            Some(answer) => guard.connection().execute("UPDATE remote_operation_dedup SET response_json = ?2 WHERE operation_id = ?1", params![id, answer]),
            None => guard.connection().execute("DELETE FROM remote_operation_dedup WHERE operation_id = ?1", params![id]),
        };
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pairs_single_use_deduplicates_writes_and_revokes_immediately() {
        let ledger = Arc::new(Mutex::new(SqlLedger::open_in_memory().unwrap()));
        let door = SqliteRemoteDoor::new(ledger).unwrap();

        let code = door.create_pairing_code().unwrap();
        let (dev, key) = door
            .exchange_pairing_code(&code.code, "Test Android Phone")
            .unwrap();

        // Single-use code cannot be reused.
        assert_eq!(
            door.exchange_pairing_code(&code.code, "Attacker"),
            Err(RemoteDoorError::InvalidPairingCode)
        );

        // Bearer key verifies and deduplicates repeated operation_id writes.
        let verified = door.verify_bearer(&key).unwrap();
        assert_eq!(verified.device_id, dev.device_id);

        let op_id = Uuid::new_v4();
        assert_eq!(
            door.deduplicate_operation(op_id, dev.device_id, "{\"ok\":1}").unwrap(),
            None
        );
        assert_eq!(
            door.deduplicate_operation(op_id, dev.device_id, "{\"ok\":2}").unwrap(),
            Some("{\"ok\":1}".into())
        );

        // Unpairing revokes immediately.
        assert!(door.unpair_device(dev.device_id));
        assert_eq!(door.verify_bearer(&key), Err(RemoteDoorError::Unauthorized));
    }
}
