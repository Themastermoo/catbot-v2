//! Optional Per-Bot Command Sandbox Brick (`command.sandbox/v1`).
//!
//! Strictly OFF by default. When enabled globally or for specific bots in Settings, wraps shell
//! commands inside Linux `bwrap` (bubblewrap) with read-only system dirs, explicit read-write
//! workspace mounts, private `/tmp`, and optional network/loopback isolation (`--unshare-net`).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use sql_ledger::{SqlLedger, SqlMigration};
use thiserror::Error;

pub const CONTRACT: &str = "command.sandbox/v1";
pub const SQL_BLOCK_ID: &str = "command_sandbox";

pub fn migrations() -> Vec<SqlMigration> {
    vec![SqlMigration {
        block_id: SQL_BLOCK_ID.into(),
        revision: 1,
        description: "create command_sandbox_policy and command_sandbox_bots tables".into(),
        sql: "CREATE TABLE IF NOT EXISTS command_sandbox_policy (
                  id INTEGER PRIMARY KEY CHECK (id = 1),
                  global_enabled INTEGER NOT NULL DEFAULT 0,
                  block_network INTEGER NOT NULL DEFAULT 0
              );
              INSERT OR IGNORE INTO command_sandbox_policy (id, global_enabled, block_network)
              VALUES (1, 0, 0);
              CREATE TABLE IF NOT EXISTS command_sandbox_bots (
                  bot_id TEXT PRIMARY KEY,
                  mode TEXT NOT NULL DEFAULT 'inherit'
              );"
            .into(),
    }]
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SandboxPolicy {
    pub global_enabled: bool,
    pub block_network: bool,
    pub bot_modes: BTreeMap<String, String>,
    pub backend_available: bool,
    pub backend_path: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SandboxPolicyPatch {
    pub global_enabled: Option<bool>,
    pub block_network: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SandboxCommand {
    pub program: String,
    pub args: Vec<String>,
}

#[derive(Debug, Error)]
pub enum SandboxError {
    #[error("invalid sandbox mode '{0}' (expected inherit, on, or off)")]
    InvalidMode(String),
    #[error("bubblewrap (bwrap) is not installed on this machine")]
    BackendUnavailable,
    #[error("database error: {0}")]
    Db(String),
}

pub fn find_bwrap() -> Option<PathBuf> {
    for candidate in ["/usr/bin/bwrap", "/bin/bwrap", "/usr/local/bin/bwrap"] {
        let p = Path::new(candidate);
        if p.is_file() {
            return Some(p.to_path_buf());
        }
    }
    std::env::var_os("PATH").and_then(|paths| {
        std::env::split_paths(&paths)
            .map(|dir| dir.join("bwrap"))
            .find(|p| p.is_file())
    })
}

pub struct SqliteCommandSandbox {
    ledger: Arc<Mutex<SqlLedger>>,
}

impl SqliteCommandSandbox {
    pub fn new(ledger: Arc<Mutex<SqlLedger>>) -> Result<Self, sql_ledger::LedgerError> {
        ledger.lock().unwrap().apply_migrations(&migrations())?;
        Ok(Self { ledger })
    }

    pub fn policy(&self) -> SandboxPolicy {
        let guard = self.ledger.lock().unwrap();
        let (global_enabled, block_network) = guard
            .connection()
            .query_row(
                "SELECT global_enabled, block_network FROM command_sandbox_policy WHERE id = 1",
                [],
                |r| Ok((r.get::<_, i64>(0)? != 0, r.get::<_, i64>(1)? != 0)),
            )
            .unwrap_or((false, false));

        let mut bot_modes = BTreeMap::new();
        if let Ok(mut stmt) = guard
            .connection()
            .prepare("SELECT bot_id, mode FROM command_sandbox_bots")
            && let Ok(rows) =
                stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
        {
            for (k, v) in rows.flatten() {
                bot_modes.insert(k, v);
            }
        }
        let backend = find_bwrap();
        SandboxPolicy {
            global_enabled,
            block_network,
            bot_modes,
            backend_available: backend.is_some(),
            backend_path: backend.map(|p| p.display().to_string()),
        }
    }

    pub fn update_policy(&self, patch: SandboxPolicyPatch) -> Result<SandboxPolicy, SandboxError> {
        let current = self.policy();
        let global_enabled = patch.global_enabled.unwrap_or(current.global_enabled);
        let block_network = patch.block_network.unwrap_or(current.block_network);
        self.ledger
            .lock()
            .unwrap()
            .connection()
            .execute(
                "UPDATE command_sandbox_policy SET global_enabled = ?1, block_network = ?2 WHERE id = 1",
                params![i64::from(global_enabled), i64::from(block_network)],
            )
            .map_err(|e| SandboxError::Db(e.to_string()))?;
        Ok(self.policy())
    }

    pub fn set_bot_mode(&self, bot_id: &str, mode: &str) -> Result<SandboxPolicy, SandboxError> {
        let clean = mode.trim().to_ascii_lowercase();
        if !matches!(clean.as_str(), "inherit" | "on" | "off") {
            return Err(SandboxError::InvalidMode(clean));
        }
        let guard = self.ledger.lock().unwrap();
        if clean == "inherit" {
            guard
                .connection()
                .execute("DELETE FROM command_sandbox_bots WHERE bot_id = ?1", params![bot_id])
                .map_err(|e| SandboxError::Db(e.to_string()))?;
        } else {
            guard
                .connection()
                .execute(
                    "INSERT INTO command_sandbox_bots (bot_id, mode) VALUES (?1, ?2)
                     ON CONFLICT(bot_id) DO UPDATE SET mode = excluded.mode",
                    params![bot_id, clean],
                )
                .map_err(|e| SandboxError::Db(e.to_string()))?;
        }
        drop(guard);
        Ok(self.policy())
    }

    pub fn should_sandbox(&self, bot_id: &str) -> (bool, bool) {
        let guard = self.ledger.lock().unwrap();
        let (global_enabled, block_network) = guard
            .connection()
            .query_row(
                "SELECT global_enabled, block_network FROM command_sandbox_policy WHERE id = 1",
                [],
                |r| Ok((r.get::<_, i64>(0)? != 0, r.get::<_, i64>(1)? != 0)),
            )
            .unwrap_or((false, false));
        let mode: Option<String> = guard
            .connection()
            .query_row(
                "SELECT mode FROM command_sandbox_bots WHERE bot_id = ?1",
                params![bot_id],
                |r| r.get(0),
            )
            .optional()
            .ok()
            .flatten();
        let enabled = match mode.as_deref() {
            Some("on") => true,
            Some("off") => false,
            _ => global_enabled,
        };
        (enabled, block_network)
    }

    /// Builds a bubblewrap (`bwrap`) invocation when sandboxing is active for `bot_id`.
    /// Returns `Ok(None)` when sandboxing is off for this bot.
    pub fn wrap_command(
        &self,
        bot_id: &str,
        cwd: &Path,
        command: &str,
        rw_dirs: &[PathBuf],
        ro_dirs: &[PathBuf],
    ) -> Result<Option<SandboxCommand>, SandboxError> {
        let (enabled, block_network) = self.should_sandbox(bot_id);
        if !enabled {
            return Ok(None);
        }
        let bwrap = find_bwrap().ok_or(SandboxError::BackendUnavailable)?;
        let mut args: Vec<String> = vec![
            "--die-with-parent".into(),
            "--new-session".into(),
            "--unshare-pid".into(),
            "--proc".into(),
            "/proc".into(),
            "--dev".into(),
            "/dev".into(),
            "--tmpfs".into(),
            "/tmp".into(),
        ];
        if block_network {
            args.push("--unshare-net".into());
        }
        for sys in ["/usr", "/bin", "/lib", "/lib64", "/etc"] {
            if Path::new(sys).exists() {
                args.push("--ro-bind".into());
                args.push(sys.into());
                args.push(sys.into());
            }
        }
        // Always mount the bot's working folder read-write.
        let cwd_str = cwd.to_string_lossy().to_string();
        args.push("--bind".into());
        args.push(cwd_str.clone());
        args.push(cwd_str.clone());

        for dir in rw_dirs {
            if dir.exists() && dir != cwd {
                let s = dir.to_string_lossy().to_string();
                args.push("--bind".into());
                args.push(s.clone());
                args.push(s);
            }
        }
        for dir in ro_dirs {
            if dir.exists() && dir != cwd {
                let s = dir.to_string_lossy().to_string();
                args.push("--ro-bind".into());
                args.push(s.clone());
                args.push(s);
            }
        }

        args.push("--chdir".into());
        args.push(cwd_str);
        args.push("--".into());
        args.push("sh".into());
        args.push("-c".into());
        args.push(command.to_string());

        Ok(Some(SandboxCommand {
            program: bwrap.to_string_lossy().to_string(),
            args,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_off_and_supports_per_bot_overrides() {
        let ledger = Arc::new(Mutex::new(SqlLedger::open_in_memory().unwrap()));
        let sb = SqliteCommandSandbox::new(ledger).unwrap();
        let pol = sb.policy();
        assert!(!pol.global_enabled);
        assert!(!pol.block_network);
        assert_eq!(sb.should_sandbox("moxie"), (false, false));

        sb.set_bot_mode("researcher", "on").unwrap();
        assert_eq!(sb.should_sandbox("researcher"), (true, false));
        assert_eq!(sb.should_sandbox("moxie"), (false, false));

        sb.update_policy(SandboxPolicyPatch {
            global_enabled: Some(true),
            block_network: Some(true),
        })
        .unwrap();
        sb.set_bot_mode("moxie", "off").unwrap();
        assert_eq!(sb.should_sandbox("moxie"), (false, true));
        assert_eq!(sb.should_sandbox("other"), (true, true));

        if find_bwrap().is_some() {
            let wrapped = sb
                .wrap_command("other", Path::new("/tmp"), "echo hi", &[], &[])
                .unwrap()
                .unwrap();
            assert!(wrapped.args.contains(&"--unshare-net".to_string()));
            assert!(wrapped.args.contains(&"echo hi".to_string()));
        }
    }
}
