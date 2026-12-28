//! Optional Per-Bot Command Sandbox Brick (`command.sandbox/v1`).
//!
//! Strictly OFF by default. When enabled globally or for specific bots in Settings, wraps shell
//! commands inside Linux `bwrap` (bubblewrap) with read-only system dirs, explicit read-write
//! workspace mounts, private `/tmp`, and optional network/loopback isolation (`--unshare-net`).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use rusqlite::{Connection, params};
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
    #[cfg(target_os = "macos")]
    #[error("command sandboxing (Linux bubblewrap/bwrap) is not supported on macOS")]
    BackendUnavailable,
    #[cfg(not(target_os = "macos"))]
    #[error("bubblewrap (bwrap) is not installed on this machine")]
    BackendUnavailable,
    #[error("database error: {0}")]
    Db(#[from] rusqlite::Error),
    #[error("command sandbox policy unavailable")]
    Unavailable,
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

    fn read_policy(conn: &Connection) -> Result<SandboxPolicy, SandboxError> {
        let (global_enabled, block_network) = conn.query_row(
            "SELECT global_enabled, block_network FROM command_sandbox_policy WHERE id = 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let mut stmt = conn.prepare("SELECT bot_id, mode FROM command_sandbox_bots")?;
        let bot_modes = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<BTreeMap<_, _>>>()?;
        let backend = find_bwrap();
        Ok(SandboxPolicy {
            global_enabled,
            block_network,
            bot_modes,
            backend_available: backend.is_some(),
            backend_path: backend.map(|p| p.display().to_string()),
        })
    }

    pub fn policy(&self) -> Result<SandboxPolicy, SandboxError> {
        let guard = self.ledger.lock().map_err(|_| SandboxError::Unavailable)?;
        Self::read_policy(guard.connection())
    }

    pub fn update_policy(&self, patch: SandboxPolicyPatch) -> Result<SandboxPolicy, SandboxError> {
        // Only write supplied fields. Concurrent patches must not undo each other.
        let guard = self.ledger.lock().map_err(|_| SandboxError::Unavailable)?;
        let conn = guard.connection();
        conn.execute(
            "UPDATE command_sandbox_policy SET global_enabled = COALESCE(?1, global_enabled),
             block_network = COALESCE(?2, block_network) WHERE id = 1",
            params![patch.global_enabled, patch.block_network],
        )?;
        Self::read_policy(conn)
    }

    pub fn set_bot_mode(&self, bot_id: &str, mode: &str) -> Result<SandboxPolicy, SandboxError> {
        let clean = mode.trim().to_ascii_lowercase();
        if !matches!(clean.as_str(), "inherit" | "on" | "off") {
            return Err(SandboxError::InvalidMode(clean));
        }
        let guard = self.ledger.lock().map_err(|_| SandboxError::Unavailable)?;
        if clean == "inherit" {
            guard.connection().execute(
                "DELETE FROM command_sandbox_bots WHERE bot_id = ?1",
                params![bot_id],
            )?;
        } else {
            guard.connection().execute(
                "INSERT INTO command_sandbox_bots (bot_id, mode) VALUES (?1, ?2)
                     ON CONFLICT(bot_id) DO UPDATE SET mode = excluded.mode",
                params![bot_id, clean],
            )?;
        }
        Self::read_policy(guard.connection())
    }

    /// Read both settings in a single consistent statement. A failed lookup must
    /// stop command execution, even if the default for a *new* policy is off.
    pub fn should_sandbox(&self, bot_id: &str) -> Result<(bool, bool), SandboxError> {
        let guard = self.ledger.lock().map_err(|_| SandboxError::Unavailable)?;
        let mut stmt = guard.connection().prepare_cached(
            "SELECT p.global_enabled, p.block_network, COALESCE(b.mode, 'inherit')
             FROM command_sandbox_policy p LEFT JOIN command_sandbox_bots b ON b.bot_id = ?1
             WHERE p.id = 1",
        )?;
        let (global, network, mode): (bool, bool, String) =
            stmt.query_row([bot_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        let enabled = match mode.as_str() {
            "on" => true,
            "off" => false,
            "inherit" => global,
            _ => return Err(SandboxError::InvalidMode(mode)),
        };
        Ok((enabled, network))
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
        let (enabled, block_network) = self.should_sandbox(bot_id)?;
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
        let pol = sb.policy().unwrap();
        assert!(!pol.global_enabled);
        assert!(!pol.block_network);
        assert_eq!(sb.should_sandbox("moxie").unwrap(), (false, false));

        sb.set_bot_mode("researcher", "on").unwrap();
        assert_eq!(sb.should_sandbox("researcher").unwrap(), (true, false));
        assert_eq!(sb.should_sandbox("moxie").unwrap(), (false, false));

        sb.update_policy(SandboxPolicyPatch {
            global_enabled: Some(true),
            block_network: Some(true),
        })
        .unwrap();
        sb.set_bot_mode("moxie", "off").unwrap();
        assert_eq!(sb.should_sandbox("moxie").unwrap(), (false, true));
        assert_eq!(sb.should_sandbox("other").unwrap(), (true, true));

        if find_bwrap().is_some() {
            let wrapped = sb
                .wrap_command("other", Path::new("/tmp"), "echo hi", &[], &[])
                .unwrap()
                .unwrap();
            assert!(wrapped.args.contains(&"--unshare-net".to_string()));
            assert!(wrapped.args.contains(&"echo hi".to_string()));
        }
    }

    #[test]
    fn unreadable_policy_blocks_wrapping_instead_of_running_unconfined() {
        let ledger = Arc::new(Mutex::new(SqlLedger::open_in_memory().unwrap()));
        let sb = SqliteCommandSandbox::new(ledger.clone()).unwrap();
        ledger
            .lock()
            .unwrap()
            .connection()
            .execute("DELETE FROM command_sandbox_policy", [])
            .unwrap();
        assert!(sb.policy().is_err());
        assert!(
            sb.wrap_command("bot", Path::new("."), "test", &[], &[])
                .is_err()
        );
    }
}
