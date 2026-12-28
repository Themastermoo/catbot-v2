//! Expansion Manager Brick (`expansion.hub/v1`).
//!
//! Persists installed out-of-process expansions, enforces loopback-only endpoints, provisions
//! per-expansion shared secrets, and supervises start/stop/restart lifecycles.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};

use chrono::Utc;
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use sql_ledger::{SqlLedger, SqlMigration};
use thiserror::Error;
use uuid::Uuid;

pub const CONTRACT: &str = "expansion.hub/v1";
pub const SQL_BLOCK_ID: &str = "expansion_hub";

pub fn migrations() -> Vec<SqlMigration> {
    vec![
        SqlMigration {
            block_id: SQL_BLOCK_ID.into(),
            revision: 1,
            description: "create expansion_hub_entries table".into(),
            sql: "CREATE TABLE IF NOT EXISTS expansion_hub_entries (
                      id TEXT PRIMARY KEY,
                      name TEXT NOT NULL,
                      icon TEXT NOT NULL DEFAULT '🧩',
                      description TEXT NOT NULL DEFAULT '',
                      endpoint TEXT NOT NULL,
                      ui_path TEXT NOT NULL DEFAULT 'desk',
                      command TEXT NOT NULL DEFAULT '',
                      args_json TEXT NOT NULL DEFAULT '[]',
                      working_dir TEXT NOT NULL DEFAULT '',
                      auth_key TEXT NOT NULL DEFAULT '',
                      auto_start INTEGER NOT NULL DEFAULT 0,
                      enabled INTEGER NOT NULL DEFAULT 1,
                      created_at TEXT NOT NULL
                  );"
                .into(),
        },
        SqlMigration {
            block_id: SQL_BLOCK_ID.into(),
            revision: 2,
            description: "add build_command and last_updated to expansion_hub_entries".into(),
            sql: "ALTER TABLE expansion_hub_entries ADD COLUMN build_command TEXT NOT NULL DEFAULT '';
                  ALTER TABLE expansion_hub_entries ADD COLUMN last_updated TEXT NOT NULL DEFAULT '';"
                .into(),
        },
    ]
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExpansionSpec {
    pub id: String,
    pub name: String,
    #[serde(default = "default_icon")]
    pub icon: String,
    #[serde(default)]
    pub description: String,
    pub endpoint: String,
    #[serde(default = "default_ui_path")]
    pub ui_path: String,
    #[serde(default)]
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub working_dir: String,
    #[serde(default)]
    pub build_command: String,
    #[serde(default)]
    pub auto_start: bool,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

fn default_icon() -> String {
    "🧩".into()
}
fn default_ui_path() -> String {
    "desk".into()
}
fn default_true() -> bool {
    true
}

/// Public expansion view (never exposes raw `auth_key`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExpansionInfo {
    pub id: String,
    pub name: String,
    pub icon: String,
    pub description: String,
    pub endpoint: String,
    pub ui_path: String,
    pub command: String,
    pub args: Vec<String>,
    pub working_dir: String,
    pub build_command: String,
    pub auto_start: bool,
    pub enabled: bool,
    pub has_key: bool,
    pub managed_running: bool,
    pub created_at: String,
    pub last_updated: String,
}

/// Manifest read from `<module_dir>/catbot-module.json` so standalone modules can be discovered,
/// installed, and rebuilt independently of Catbot V2.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModuleManifest {
    pub id: String,
    pub name: String,
    #[serde(default = "default_icon")]
    pub icon: String,
    #[serde(default)]
    pub description: String,
    pub endpoint: String,
    #[serde(default = "default_ui_path")]
    pub ui_path: String,
    #[serde(default)]
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub build_command: String,
    #[serde(default)]
    pub auto_start: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiscoveredModule {
    pub manifest: ModuleManifest,
    pub path: String,
    pub binary_exists: bool,
    pub git_rev: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModuleUpdateResult {
    pub id: String,
    pub git_note: String,
    pub build_output: String,
    pub git_rev: Option<String>,
    pub updated_at: String,
}

#[derive(Debug, Clone)]
pub struct ExpansionResolved {
    pub id: String,
    pub endpoint: String,
    pub ui_path: String,
    pub auth_key: Option<String>,
}

#[derive(Debug, Error)]
pub enum ExpansionError {
    #[error("invalid expansion id '{0}': use lowercase letters, digits, '-' or '_'")]
    InvalidId(String),
    #[error("expansion endpoint must use http:// on loopback (127.0.0.1, localhost, [::1])")]
    NonLoopbackEndpoint,
    #[error("expansion '{0}' not found")]
    NotFound(String),
    #[error("expansion '{0}' has no launch command configured")]
    NoCommand(String),
    #[error("failed to launch expansion '{0}': {1}")]
    Spawn(String, String),
    #[error("module manifest error: {0}")]
    Manifest(String),
    #[error("module build failed for '{0}': {1}")]
    BuildFailed(String, String),
    #[error("database error: {0}")]
    Db(String),
}

pub fn is_valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 48
        && id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
}

pub fn is_loopback_http(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("http://") else {
        return false;
    };
    let host = rest.split('/').next().unwrap_or("");
    host.starts_with("127.0.0.1:")
        || host == "127.0.0.1"
        || host.starts_with("localhost:")
        || host == "localhost"
        || host.starts_with("[::1]:")
        || host == "[::1]"
}

pub fn git_rev_for(dir: &Path) -> Option<String> {
    if !dir.is_dir() {
        return None;
    }
    let out = Command::new("git")
        .args(["-C", &dir.to_string_lossy(), "rev-parse", "--short", "HEAD"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (!s.is_empty()).then_some(s)
}

fn resolve_module_command(module_dir: &Path, raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let p = Path::new(trimmed);
    if p.is_absolute() {
        trimmed.to_string()
    } else {
        module_dir.join(p).to_string_lossy().to_string()
    }
}

pub fn load_manifest(module_dir: &Path) -> Result<ModuleManifest, ExpansionError> {
    let path = module_dir.join("catbot-module.json");
    let raw = std::fs::read_to_string(&path)
        .map_err(|e| ExpansionError::Manifest(format!("could not read {}: {e}", path.display())))?;
    let manifest: ModuleManifest = serde_json::from_str(&raw)
        .map_err(|e| ExpansionError::Manifest(format!("invalid JSON in {}: {e}", path.display())))?;
    if !is_valid_id(&manifest.id) {
        return Err(ExpansionError::InvalidId(manifest.id));
    }
    if !is_loopback_http(manifest.endpoint.trim()) {
        return Err(ExpansionError::NonLoopbackEndpoint);
    }
    Ok(manifest)
}

/// Scans immediate subdirectories of `projects_dir` for `catbot-module.json` manifests (read-only).
pub fn discover_in_dir(projects_dir: &Path) -> Vec<DiscoveredModule> {
    let Ok(entries) = std::fs::read_dir(projects_dir) else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for entry in entries.flatten() {
        let dir = entry.path();
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if !dir.is_dir() || name_str.starts_with('.') {
            continue;
        }
        let Ok(manifest) = load_manifest(&dir) else {
            continue;
        };
        let resolved_cmd = resolve_module_command(&dir, &manifest.command);
        let binary_exists = !resolved_cmd.is_empty() && Path::new(&resolved_cmd).is_file();
        found.push(DiscoveredModule {
            git_rev: git_rev_for(&dir),
            binary_exists,
            path: dir.to_string_lossy().to_string(),
            manifest,
        });
    }
    found.sort_by_key(|a| a.manifest.name.to_lowercase());
    found
}

pub struct SqliteExpansionHub {
    ledger: Arc<Mutex<SqlLedger>>,
    procs: Mutex<HashMap<String, Child>>,
}

impl SqliteExpansionHub {
    pub fn new(ledger: Arc<Mutex<SqlLedger>>) -> Result<Self, sql_ledger::LedgerError> {
        ledger.lock().unwrap().apply_migrations(&migrations())?;
        Ok(Self {
            ledger,
            procs: Mutex::new(HashMap::new()),
        })
    }

    pub fn register(
        &self,
        spec: ExpansionSpec,
        explicit_key: Option<String>,
    ) -> Result<ExpansionInfo, ExpansionError> {
        if !is_valid_id(&spec.id) {
            return Err(ExpansionError::InvalidId(spec.id));
        }
        let endpoint = spec.endpoint.trim().trim_end_matches('/').to_string();
        if !is_loopback_http(&endpoint) {
            return Err(ExpansionError::NonLoopbackEndpoint);
        }
        let existing_key: Option<String> = self
            .ledger
            .lock()
            .unwrap()
            .connection()
            .query_row(
                "SELECT auth_key FROM expansion_hub_entries WHERE id = ?1",
                params![spec.id],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| ExpansionError::Db(e.to_string()))?;

        let key = explicit_key
            .filter(|k| !k.trim().is_empty())
            .or_else(|| existing_key.filter(|k| !k.trim().is_empty()))
            .unwrap_or_else(|| format!("exp-{}-{}", Uuid::new_v4().simple(), Uuid::new_v4().simple()));

        let args_json =
            serde_json::to_string(&spec.args).map_err(|e| ExpansionError::Db(e.to_string()))?;
        let ui_path = spec.ui_path.trim().trim_start_matches('/').to_string();
        let ui_path = if ui_path.is_empty() { "desk".into() } else { ui_path };

        self.ledger
            .lock()
            .unwrap()
            .connection()
            .execute(
                "INSERT INTO expansion_hub_entries
                 (id, name, icon, description, endpoint, ui_path, command, args_json, working_dir, build_command, auth_key, auto_start, enabled, created_at, last_updated)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, '')
                 ON CONFLICT(id) DO UPDATE SET
                   name = excluded.name,
                   icon = excluded.icon,
                   description = excluded.description,
                   endpoint = excluded.endpoint,
                   ui_path = excluded.ui_path,
                   command = excluded.command,
                   args_json = excluded.args_json,
                   working_dir = excluded.working_dir,
                   build_command = excluded.build_command,
                   auth_key = excluded.auth_key,
                   auto_start = excluded.auto_start,
                   enabled = excluded.enabled",
                params![
                    spec.id,
                    spec.name.trim(),
                    if spec.icon.trim().is_empty() { "🧩" } else { spec.icon.trim() },
                    spec.description.trim(),
                    endpoint,
                    ui_path,
                    spec.command.trim(),
                    args_json,
                    spec.working_dir.trim(),
                    spec.build_command.trim(),
                    key,
                    i64::from(spec.auto_start),
                    i64::from(spec.enabled),
                    Utc::now().to_rfc3339(),
                ],
            )
            .map_err(|e| ExpansionError::Db(e.to_string()))?;

        self.get(&spec.id)
            .ok_or(ExpansionError::NotFound(spec.id))
    }

    pub fn list(&self) -> Vec<ExpansionInfo> {
        let mut procs = self.procs.lock().unwrap();
        // Reap exited processes cleanly.
        procs.retain(|_, child| matches!(child.try_wait(), Ok(None)));
        let running_ids: Vec<String> = procs.keys().cloned().collect();
        drop(procs);

        let guard = self.ledger.lock().unwrap();
        let Ok(mut stmt) = guard.connection().prepare(
            "SELECT id, name, icon, description, endpoint, ui_path, command, args_json, working_dir, build_command, auth_key, auto_start, enabled, created_at, last_updated
             FROM expansion_hub_entries
             ORDER BY created_at ASC, id ASC",
        ) else {
            return Vec::new();
        };
        stmt.query_map([], |row| {
            let id: String = row.get(0)?;
            let args_json: String = row.get(7)?;
            let auth_key: String = row.get(10)?;
            let managed_running = running_ids.iter().any(|r| r == &id);
            Ok(ExpansionInfo {
                id,
                name: row.get(1)?,
                icon: row.get(2)?,
                description: row.get(3)?,
                endpoint: row.get(4)?,
                ui_path: row.get(5)?,
                command: row.get(6)?,
                args: serde_json::from_str(&args_json).unwrap_or_default(),
                working_dir: row.get(8)?,
                build_command: row.get(9)?,
                has_key: !auth_key.is_empty(),
                auto_start: row.get::<_, i64>(11)? != 0,
                enabled: row.get::<_, i64>(12)? != 0,
                managed_running,
                created_at: row.get(13)?,
                last_updated: row.get(14)?,
            })
        })
        .map(|rows| rows.flatten().collect())
        .unwrap_or_default()
    }

    pub fn get(&self, id: &str) -> Option<ExpansionInfo> {
        self.list().into_iter().find(|e| e.id == id)
    }

    pub fn resolve(&self, id: &str) -> Option<ExpansionResolved> {
        let guard = self.ledger.lock().unwrap();
        guard
            .connection()
            .query_row(
                "SELECT id, endpoint, ui_path, auth_key FROM expansion_hub_entries WHERE id = ?1 AND enabled = 1",
                params![id],
                |row| {
                    let endpoint: String = row.get(1)?;
                    let auth_key: String = row.get(3)?;
                    Ok(ExpansionResolved {
                        id: row.get(0)?,
                        endpoint,
                        ui_path: row.get(2)?,
                        auth_key: (!auth_key.is_empty()).then_some(auth_key),
                    })
                },
            )
            .optional()
            .ok()
            .flatten()
            .filter(|r| is_loopback_http(&r.endpoint))
    }

    pub fn start(&self, id: &str) -> Result<ExpansionInfo, ExpansionError> {
        let row = {
            let guard = self.ledger.lock().unwrap();
            guard
                .connection()
                .query_row(
                    "SELECT command, args_json, working_dir, endpoint, auth_key FROM expansion_hub_entries WHERE id = ?1",
                    params![id],
                    |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, String>(2)?,
                            r.get::<_, String>(3)?,
                            r.get::<_, String>(4)?,
                        ))
                    },
                )
                .optional()
                .map_err(|e| ExpansionError::Db(e.to_string()))?
        };
        let Some((command, args_json, working_dir, endpoint, auth_key)) = row else {
            return Err(ExpansionError::NotFound(id.into()));
        };
        if command.trim().is_empty() {
            return Err(ExpansionError::NoCommand(id.into()));
        }

        let mut procs = self.procs.lock().unwrap();
        if let Some(child) = procs.get_mut(id)
            && matches!(child.try_wait(), Ok(None))
        {
            drop(procs);
            return self.get(id).ok_or_else(|| ExpansionError::NotFound(id.into()));
        }

        let args: Vec<String> = serde_json::from_str(&args_json).unwrap_or_default();
        let mut cmd = Command::new(command.trim());
        cmd.args(&args)
            .env("CATBOT_EXPANSION_ID", id)
            .env("CATBOT_EXPANSION_ENDPOINT", &endpoint)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        if !auth_key.is_empty() {
            cmd.env("CATBOT_EXPANSION_KEY", &auth_key);
        }
        if !working_dir.trim().is_empty() {
            cmd.current_dir(working_dir.trim());
        }
        let child = cmd
            .spawn()
            .map_err(|e| ExpansionError::Spawn(id.into(), e.to_string()))?;
        procs.insert(id.to_string(), child);
        drop(procs);
        self.get(id).ok_or_else(|| ExpansionError::NotFound(id.into()))
    }

    pub fn stop(&self, id: &str) -> Result<bool, ExpansionError> {
        let mut procs = self.procs.lock().unwrap();
        if let Some(mut child) = procs.remove(id) {
            let _ = child.kill();
            let _ = child.wait();
            return Ok(true);
        }
        Ok(false)
    }

    pub fn set_enabled(&self, id: &str, enabled: bool) -> Result<ExpansionInfo, ExpansionError> {
        let n = self
            .ledger
            .lock()
            .unwrap()
            .connection()
            .execute(
                "UPDATE expansion_hub_entries SET enabled = ?2 WHERE id = ?1",
                params![id, i64::from(enabled)],
            )
            .map_err(|e| ExpansionError::Db(e.to_string()))?;
        if n == 0 {
            return Err(ExpansionError::NotFound(id.into()));
        }
        if !enabled {
            let _ = self.stop(id);
        }
        self.get(id).ok_or_else(|| ExpansionError::NotFound(id.into()))
    }

    pub fn install_from_dir(&self, module_dir: &Path) -> Result<ExpansionInfo, ExpansionError> {
        let dir = module_dir
            .canonicalize()
            .unwrap_or_else(|_| module_dir.to_path_buf());
        let manifest = load_manifest(&dir)?;
        let command = resolve_module_command(&dir, &manifest.command);
        let spec = ExpansionSpec {
            id: manifest.id,
            name: manifest.name,
            icon: manifest.icon,
            description: manifest.description,
            endpoint: manifest.endpoint,
            ui_path: manifest.ui_path,
            command,
            args: manifest.args,
            working_dir: dir.to_string_lossy().to_string(),
            build_command: manifest.build_command,
            auto_start: manifest.auto_start,
            enabled: true,
        };
        self.register(spec, None)
    }

    /// Rebuilds a single module in its own `working_dir` without touching Catbot V2.
    ///
    /// Optionally attempts `git pull --ff-only` when an upstream remote is configured (offline or
    /// local-only repos are skipped cleanly without failing the build).
    pub fn update_module(
        &self,
        id: &str,
        pull_git: bool,
    ) -> Result<ModuleUpdateResult, ExpansionError> {
        let info = self
            .get(id)
            .ok_or_else(|| ExpansionError::NotFound(id.into()))?;
        let work_dir = PathBuf::from(info.working_dir.trim());
        if info.working_dir.trim().is_empty() || !work_dir.is_dir() {
            return Err(ExpansionError::BuildFailed(
                id.into(),
                "module has no valid working directory".into(),
            ));
        }

        // Refresh manifest metadata if catbot-module.json exists in working_dir.
        if let Ok(manifest) = load_manifest(&work_dir) {
            let cmd = resolve_module_command(&work_dir, &manifest.command);
            let _ = self.register(
                ExpansionSpec {
                    id: info.id.clone(),
                    name: manifest.name,
                    icon: manifest.icon,
                    description: manifest.description,
                    endpoint: manifest.endpoint,
                    ui_path: manifest.ui_path,
                    command: cmd,
                    args: manifest.args,
                    working_dir: work_dir.to_string_lossy().to_string(),
                    build_command: manifest.build_command,
                    auto_start: manifest.auto_start,
                    enabled: info.enabled,
                },
                None,
            );
        }
        let refreshed = self
            .get(id)
            .ok_or_else(|| ExpansionError::NotFound(id.into()))?;

        let mut git_note = "local repo".to_string();
        if pull_git && work_dir.join(".git").exists() {
            let has_upstream = Command::new("git")
                .args([
                    "-C",
                    &work_dir.to_string_lossy(),
                    "rev-parse",
                    "--abbrev-ref",
                    "--symbolic-full-name",
                    "@{u}",
                ])
                .output()
                .ok()
                .is_some_and(|o| o.status.success());
            if has_upstream {
                match Command::new("git")
                    .args(["-C", &work_dir.to_string_lossy(), "pull", "--ff-only"])
                    .output()
                {
                    Ok(o) if o.status.success() => {
                        let s = String::from_utf8_lossy(&o.stdout).trim().to_string();
                        git_note = if s.is_empty() { "git up to date".into() } else { s };
                    }
                    Ok(o) => {
                        let e = String::from_utf8_lossy(&o.stderr).trim().to_string();
                        git_note = format!("git pull skipped ({})", e.lines().next().unwrap_or("offline"));
                    }
                    Err(e) => git_note = format!("git pull skipped ({e})"),
                }
            }
        }

        let build_cmd = refreshed.build_command.trim();
        let build_output = if build_cmd.is_empty() {
            "No build command configured; restarted as-is.".to_string()
        } else {
            let out = Command::new("sh")
                .args(["-c", build_cmd])
                .current_dir(&work_dir)
                .output()
                .map_err(|e| ExpansionError::BuildFailed(id.into(), e.to_string()))?;
            let combined = format!(
                "{}\n{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            )
            .trim()
            .to_string();
            if !out.status.success() {
                let tail: String = combined.chars().rev().take(1200).collect::<String>().chars().rev().collect();
                return Err(ExpansionError::BuildFailed(id.into(), tail));
            }
            combined
                .chars()
                .rev()
                .take(800)
                .collect::<String>()
                .chars()
                .rev()
                .collect()
        };

        let updated_at = Utc::now().to_rfc3339();
        let _ = self.ledger.lock().unwrap().connection().execute(
            "UPDATE expansion_hub_entries SET last_updated = ?2 WHERE id = ?1",
            params![id, &updated_at],
        );

        Ok(ModuleUpdateResult {
            id: id.into(),
            git_note,
            build_output,
            git_rev: git_rev_for(&work_dir),
            updated_at,
        })
    }

    pub fn remove(&self, id: &str) -> Result<bool, ExpansionError> {
        let _ = self.stop(id);
        let n = self
            .ledger
            .lock()
            .unwrap()
            .connection()
            .execute("DELETE FROM expansion_hub_entries WHERE id = ?1", params![id])
            .map_err(|e| ExpansionError::Db(e.to_string()))?;
        Ok(n > 0)
    }

    pub fn stop_all(&self) {
        let mut procs = self.procs.lock().unwrap();
        for (_, mut child) in procs.drain() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl Drop for SqliteExpansionHub {
    fn drop(&mut self) {
        self.stop_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registers_resolves_and_enforces_loopback() {
        let ledger = Arc::new(Mutex::new(SqlLedger::open_in_memory().unwrap()));
        let hub = SqliteExpansionHub::new(ledger).unwrap();

        let bad = hub.register(
            ExpansionSpec {
                id: "cad".into(),
                name: "CAD Studio".into(),
                icon: "📐".into(),
                description: "3D CAD".into(),
                endpoint: "http://192.0.2.20:8800".into(),
                ui_path: "desk".into(),
                command: String::new(),
                args: vec![],
                working_dir: String::new(),
                build_command: String::new(),
                auto_start: false,
                enabled: true,
            },
            None,
        );
        assert!(matches!(bad, Err(ExpansionError::NonLoopbackEndpoint)));

        let ok = hub
            .register(
                ExpansionSpec {
                    id: "cad-studio".into(),
                    name: "CAD Studio".into(),
                    icon: "📐".into(),
                    description: "Parametric CAD".into(),
                    endpoint: "http://127.0.0.1:8801/".into(),
                    ui_path: "/desk".into(),
                    command: String::new(),
                    args: vec![],
                    working_dir: String::new(),
                    build_command: String::new(),
                    auto_start: false,
                    enabled: true,
                },
                None,
            )
            .unwrap();
        assert!(ok.has_key);
        assert_eq!(ok.endpoint, "http://127.0.0.1:8801");
        assert_eq!(ok.ui_path, "desk");

        let resolved = hub.resolve("cad-studio").unwrap();
        assert!(resolved.auth_key.is_some());
        assert_eq!(hub.list().len(), 1);
        assert!(hub.remove("cad-studio").unwrap());
        assert!(hub.list().is_empty());
    }

    #[test]
    fn discovers_installs_toggles_and_updates_module_from_manifest() {
        let dir = std::env::temp_dir().join(format!("catbot-mod-test-{}", Uuid::new_v4().simple()));
        let mod_dir = dir.join("DemoMod");
        std::fs::create_dir_all(&mod_dir).unwrap();
        std::fs::write(
            mod_dir.join("catbot-module.json"),
            r#"{
              "id": "demo-mod",
              "name": "Demo Module",
              "icon": "🔧",
              "description": "Independent test module",
              "endpoint": "http://127.0.0.1:8899",
              "ui_path": "desk",
              "command": "run.sh",
              "build_command": "echo built-demo-ok",
              "auto_start": false
            }"#,
        )
        .unwrap();

        let found = discover_in_dir(&dir);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].manifest.id, "demo-mod");

        let ledger = Arc::new(Mutex::new(SqlLedger::open_in_memory().unwrap()));
        let hub = SqliteExpansionHub::new(ledger).unwrap();
        let installed = hub.install_from_dir(&mod_dir).unwrap();
        assert_eq!(installed.id, "demo-mod");
        assert!(installed.enabled);
        assert_eq!(installed.build_command, "echo built-demo-ok");

        let updated = hub.update_module("demo-mod", false).unwrap();
        assert!(updated.build_output.contains("built-demo-ok"));

        let disabled = hub.set_enabled("demo-mod", false).unwrap();
        assert!(!disabled.enabled);
        assert!(hub.resolve("demo-mod").is_none());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
