//! Persistent SQLite-backed native Project Hub (`project.workspace/v1`, `project.tasks/v1`).
//!
//! Owns the `project` SQL block (`projects`, `project_owners`, `project_tasks`), writes
//! `.catbot-project.toml` manifests non-destructively, scaffolds Markdown spec/index files
//! per the user's configured standard without overwriting existing docs, and toggles
//! multi-bot / multi-team ownership immediately.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use chrono::{DateTime, Utc};
use project_port::{
    DocStandardProfile, OwnerRef, ProjectError, ProjectRecord, ProjectTask, ProjectWorkspacePort,
    TaskStatus,
};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use sql_ledger::{SqlLedger, SqlMigration};
use uuid::Uuid;

pub const SQL_BLOCK_ID: &str = "project";

pub fn migrations() -> Vec<SqlMigration> {
    vec![SqlMigration {
        block_id: SQL_BLOCK_ID.into(),
        revision: 1,
        description: "create projects, project_owners, and project_tasks tables".into(),
        sql: "CREATE TABLE IF NOT EXISTS projects (
                  project_id TEXT PRIMARY KEY,
                  name TEXT NOT NULL,
                  root_path TEXT NOT NULL UNIQUE,
                  standard_name TEXT NOT NULL,
                  spec_rel_path TEXT NOT NULL,
                  index_rel_path TEXT NOT NULL,
                  enforce_ste INTEGER NOT NULL DEFAULT 1,
                  is_open INTEGER NOT NULL DEFAULT 1,
                  created_at TEXT NOT NULL,
                  updated_at TEXT NOT NULL
              );
              CREATE TABLE IF NOT EXISTS project_owners (
                  project_id TEXT NOT NULL REFERENCES projects(project_id) ON DELETE CASCADE,
                  owner_kind TEXT NOT NULL,
                  owner_id TEXT NOT NULL,
                  assigned_at TEXT NOT NULL,
                  PRIMARY KEY (project_id, owner_kind, owner_id)
              );
              CREATE TABLE IF NOT EXISTS project_tasks (
                  task_id TEXT PRIMARY KEY,
                  project_id TEXT NOT NULL REFERENCES projects(project_id) ON DELETE CASCADE,
                  title TEXT NOT NULL,
                  assigned_bot TEXT,
                  status TEXT NOT NULL,
                  created_at TEXT NOT NULL,
                  updated_at TEXT NOT NULL
              );
              CREATE INDEX IF NOT EXISTS idx_project_tasks_project
                  ON project_tasks(project_id, status);"
            .into(),
    }]
}

#[derive(Debug, Serialize, Deserialize)]
struct ProjectManifestFile {
    project_id: Uuid,
    name: String,
    doc_standard: DocStandardProfile,
}

/// Persistent SQLite implementation of `ProjectWorkspacePort`.
pub struct SqliteProjectHub {
    ledger: Arc<Mutex<SqlLedger>>,
}

impl SqliteProjectHub {
    pub fn new(ledger: Arc<Mutex<SqlLedger>>) -> Result<Self, sql_ledger::LedgerError> {
        ledger.lock().unwrap().apply_migrations(&migrations())?;
        Ok(Self { ledger })
    }

    pub fn list_projects(&self) -> Result<Vec<ProjectRecord>, ProjectError> {
        let guard = self.ledger.lock().unwrap();
        let conn = guard.connection();
        let mut stmt = conn
            .prepare(
                "SELECT project_id, name, root_path, standard_name, spec_rel_path,
                        index_rel_path, enforce_ste, is_open, created_at, updated_at
                 FROM projects ORDER BY updated_at DESC",
            )
            .map_err(|_| ProjectError::EmptyName)?;

        let rows = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, String>(5)?,
                    r.get::<_, i64>(6)? != 0,
                    r.get::<_, i64>(7)? != 0,
                    r.get::<_, String>(8)?,
                    r.get::<_, String>(9)?,
                ))
            })
            .map_err(|_| ProjectError::EmptyName)?;

        let mut out = Vec::new();
        for row in rows {
            let (id_s, name, root, std_name, spec_rel, idx_rel, ste, is_open, c_at, u_at) =
                row.map_err(|_| ProjectError::EmptyName)?;
            let project_id = Uuid::parse_str(&id_s).map_err(|_| ProjectError::EmptyName)?;
            let owners = load_owners(conn, &id_s);
            out.push(ProjectRecord {
                project_id,
                name,
                root_path: PathBuf::from(root),
                owners,
                doc_standard: DocStandardProfile {
                    standard_name: std_name,
                    spec_rel_path: spec_rel,
                    index_rel_path: idx_rel,
                    enforce_ste: ste,
                },
                is_open,
                created_at: parse_dt(&c_at),
                updated_at: parse_dt(&u_at),
            });
        }
        Ok(out)
    }

    pub fn get_project(&self, project_id: Uuid) -> Result<ProjectRecord, ProjectError> {
        let guard = self.ledger.lock().unwrap();
        load_project(guard.connection(), project_id)
    }

    pub fn set_task_status(
        &self,
        task_id: Uuid,
        status: TaskStatus,
    ) -> Result<ProjectTask, ProjectError> {
        let guard = self.ledger.lock().unwrap();
        let conn = guard.connection();
        let now = Utc::now().to_rfc3339();
        let changed = conn
            .execute(
                "UPDATE project_tasks SET status = ?1, updated_at = ?2 WHERE task_id = ?3",
                params![status_to_str(status), now, task_id.to_string()],
            )
            .map_err(|_| ProjectError::TaskNotFound(task_id))?;
        if changed == 0 {
            return Err(ProjectError::TaskNotFound(task_id));
        }
        load_task(conn, task_id)
    }

    /// Scaffolds `.catbot-project.toml` and standard Markdown spec/index files without overwriting.
    fn sync_project_docs(rec: &ProjectRecord) {
        let _ = std::fs::create_dir_all(&rec.root_path);
        let manifest_path = rec.root_path.join(".catbot-project.toml");
        if let Ok(text) = toml::to_string_pretty(&ProjectManifestFile {
            project_id: rec.project_id,
            name: rec.name.clone(),
            doc_standard: rec.doc_standard.clone(),
        }) {
            let _ = std::fs::write(manifest_path, text);
        }

        // Seed standard spec and index files if safe relative paths and not already present.
        if let Some(spec_path) = safe_join(&rec.root_path, &rec.doc_standard.spec_rel_path)
            && !spec_path.exists()
        {
            if let Some(parent) = spec_path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let today = Utc::now().format("%Y-%m-%d");
            let content = format!(
                "---\ntype: topic\nsummary: Living specification for {} ({})\nstatus: active\ncreated: {today}\nupdated: {today}\n---\n\n# {} Spec\n\n## 1. Purpose\n\n## 2. Scope\n\n## 4. Functional requirements\n\n## 5. Architecture and interfaces\n",
                rec.name, rec.doc_standard.standard_name, rec.name
            );
            let _ = std::fs::write(spec_path, content);
        }

        if let Some(index_path) = safe_join(&rec.root_path, &rec.doc_standard.index_rel_path)
            && !index_path.exists()
        {
            if let Some(parent) = index_path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let today = Utc::now().format("%Y-%m-%d");
            let content = format!(
                "---\ntype: moc\nsummary: Documentation index for {}\ncreated: {today}\nupdated: {today}\n---\n\n# {} Documentation Index\n\n- Standard: `{}`\n- Living spec: `{}`\n",
                rec.name, rec.name, rec.doc_standard.standard_name, rec.doc_standard.spec_rel_path
            );
            let _ = std::fs::write(index_path, content);
        }
    }
}

impl ProjectWorkspacePort for SqliteProjectHub {
    fn save_project(
        &self,
        name: String,
        root_path: PathBuf,
        doc_standard: DocStandardProfile,
    ) -> Result<ProjectRecord, ProjectError> {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return Err(ProjectError::EmptyName);
        }
        if !root_path.is_absolute() {
            return Err(ProjectError::RelativeRootPath(
                root_path.display().to_string(),
            ));
        }

        let now = Utc::now();
        let now_s = now.to_rfc3339();
        let root_s = root_path.to_string_lossy().to_string();

        let guard = self.ledger.lock().unwrap();
        let conn = guard.connection();

        // Re-opening an already-saved root_path updates metadata instead of failing.
        let existing_id: Option<String> = conn
            .query_row(
                "SELECT project_id FROM projects WHERE root_path = ?1",
                params![root_s],
                |r| r.get(0),
            )
            .optional()
            .unwrap_or(None);

        let project_id = if let Some(id_s) = existing_id {
            let pid = Uuid::parse_str(&id_s).unwrap_or_else(|_| Uuid::new_v4());
            let _ = conn.execute(
                "UPDATE projects
                 SET name = ?1, standard_name = ?2, spec_rel_path = ?3,
                     index_rel_path = ?4, enforce_ste = ?5, is_open = 1, updated_at = ?6
                 WHERE project_id = ?7",
                params![
                    trimmed,
                    doc_standard.standard_name,
                    doc_standard.spec_rel_path,
                    doc_standard.index_rel_path,
                    i64::from(doc_standard.enforce_ste),
                    now_s,
                    id_s
                ],
            );
            pid
        } else {
            let pid = Uuid::new_v4();
            let _ = conn.execute(
                "INSERT INTO projects (
                     project_id, name, root_path, standard_name, spec_rel_path,
                     index_rel_path, enforce_ste, is_open, created_at, updated_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 1, ?8, ?8)",
                params![
                    pid.to_string(),
                    trimmed,
                    root_s,
                    doc_standard.standard_name,
                    doc_standard.spec_rel_path,
                    doc_standard.index_rel_path,
                    i64::from(doc_standard.enforce_ste),
                    now_s
                ],
            );
            pid
        };

        let rec = load_project(conn, project_id)?;
        drop(guard);
        Self::sync_project_docs(&rec);
        Ok(rec)
    }

    fn open_project(&self, project_id: Uuid) -> Result<ProjectRecord, ProjectError> {
        let guard = self.ledger.lock().unwrap();
        let conn = guard.connection();
        let now = Utc::now().to_rfc3339();
        let changed = conn
            .execute(
                "UPDATE projects SET is_open = 1, updated_at = ?1 WHERE project_id = ?2",
                params![now, project_id.to_string()],
            )
            .map_err(|_| ProjectError::NotFound(project_id))?;
        if changed == 0 {
            return Err(ProjectError::NotFound(project_id));
        }
        load_project(conn, project_id)
    }

    fn close_project(&self, project_id: Uuid) -> Result<ProjectRecord, ProjectError> {
        let guard = self.ledger.lock().unwrap();
        let conn = guard.connection();
        let now = Utc::now().to_rfc3339();
        let changed = conn
            .execute(
                "UPDATE projects SET is_open = 0, updated_at = ?1 WHERE project_id = ?2",
                params![now, project_id.to_string()],
            )
            .map_err(|_| ProjectError::NotFound(project_id))?;
        if changed == 0 {
            return Err(ProjectError::NotFound(project_id));
        }
        load_project(conn, project_id)
    }

    fn set_owner(
        &self,
        project_id: Uuid,
        owner: OwnerRef,
        assigned: bool,
    ) -> Result<ProjectRecord, ProjectError> {
        let guard = self.ledger.lock().unwrap();
        let conn = guard.connection();
        // Ensure project exists first.
        let _ = load_project(conn, project_id)?;
        let (kind, owner_id) = match owner {
            OwnerRef::Bot(id) => ("bot", id),
            OwnerRef::Team(id) => ("team", id),
        };
        let now = Utc::now().to_rfc3339();
        if assigned {
            let _ = conn.execute(
                "INSERT OR IGNORE INTO project_owners (project_id, owner_kind, owner_id, assigned_at)
                 VALUES (?1, ?2, ?3, ?4)",
                params![project_id.to_string(), kind, owner_id, now],
            );
        } else {
            let _ = conn.execute(
                "DELETE FROM project_owners
                 WHERE project_id = ?1 AND owner_kind = ?2 AND owner_id = ?3",
                params![project_id.to_string(), kind, owner_id],
            );
        }
        let _ = conn.execute(
            "UPDATE projects SET updated_at = ?1 WHERE project_id = ?2",
            params![now, project_id.to_string()],
        );
        load_project(conn, project_id)
    }

    fn create_task(
        &self,
        project_id: Uuid,
        title: String,
        assigned_bot: Option<String>,
    ) -> Result<ProjectTask, ProjectError> {
        let trimmed = title.trim();
        if trimmed.is_empty() {
            return Err(ProjectError::EmptyTaskTitle);
        }
        let guard = self.ledger.lock().unwrap();
        let conn = guard.connection();
        let _ = load_project(conn, project_id)?;

        let task_id = Uuid::new_v4();
        let now = Utc::now().to_rfc3339();
        let _ = conn.execute(
            "INSERT INTO project_tasks (task_id, project_id, title, assigned_bot, status, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, 'pending', ?5, ?5)",
            params![task_id.to_string(), project_id.to_string(), trimmed, assigned_bot, now],
        );
        load_task(conn, task_id)
    }

    fn assign_task(
        &self,
        task_id: Uuid,
        assigned_bot: Option<String>,
    ) -> Result<ProjectTask, ProjectError> {
        let guard = self.ledger.lock().unwrap();
        let conn = guard.connection();
        let now = Utc::now().to_rfc3339();
        let changed = conn
            .execute(
                "UPDATE project_tasks SET assigned_bot = ?1, updated_at = ?2 WHERE task_id = ?3",
                params![assigned_bot, now, task_id.to_string()],
            )
            .map_err(|_| ProjectError::TaskNotFound(task_id))?;
        if changed == 0 {
            return Err(ProjectError::TaskNotFound(task_id));
        }
        load_task(conn, task_id)
    }

    fn list_tasks(&self, project_id: Uuid) -> Result<Vec<ProjectTask>, ProjectError> {
        let guard = self.ledger.lock().unwrap();
        let conn = guard.connection();
        let _ = load_project(conn, project_id)?;
        let mut stmt = conn
            .prepare(
                "SELECT task_id, project_id, title, assigned_bot, status, created_at, updated_at
                 FROM project_tasks WHERE project_id = ?1 ORDER BY created_at ASC",
            )
            .map_err(|_| ProjectError::NotFound(project_id))?;
        let rows = stmt
            .query_map(params![project_id.to_string()], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, Option<String>>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, String>(5)?,
                    r.get::<_, String>(6)?,
                ))
            })
            .map_err(|_| ProjectError::NotFound(project_id))?;

        let mut out = Vec::new();
        for row in rows {
            let (tid, pid, title, bot, st, c_at, u_at) =
                row.map_err(|_| ProjectError::NotFound(project_id))?;
            out.push(ProjectTask {
                task_id: Uuid::parse_str(&tid).unwrap_or_else(|_| Uuid::new_v4()),
                project_id: Uuid::parse_str(&pid).unwrap_or(project_id),
                title,
                assigned_bot: bot,
                status: str_to_status(&st),
                created_at: parse_dt(&c_at),
                updated_at: parse_dt(&u_at),
            });
        }
        Ok(out)
    }
}

fn load_project(
    conn: &rusqlite::Connection,
    project_id: Uuid,
) -> Result<ProjectRecord, ProjectError> {
    let id_s = project_id.to_string();
    let row = conn
        .query_row(
            "SELECT name, root_path, standard_name, spec_rel_path,
                    index_rel_path, enforce_ste, is_open, created_at, updated_at
             FROM projects WHERE project_id = ?1",
            params![id_s],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, i64>(5)? != 0,
                    r.get::<_, i64>(6)? != 0,
                    r.get::<_, String>(7)?,
                    r.get::<_, String>(8)?,
                ))
            },
        )
        .optional()
        .map_err(|_| ProjectError::NotFound(project_id))?
        .ok_or(ProjectError::NotFound(project_id))?;

    let owners = load_owners(conn, &id_s);
    Ok(ProjectRecord {
        project_id,
        name: row.0,
        root_path: PathBuf::from(row.1),
        owners,
        doc_standard: DocStandardProfile {
            standard_name: row.2,
            spec_rel_path: row.3,
            index_rel_path: row.4,
            enforce_ste: row.5,
        },
        is_open: row.6,
        created_at: parse_dt(&row.7),
        updated_at: parse_dt(&row.8),
    })
}

fn load_owners(conn: &rusqlite::Connection, project_id: &str) -> BTreeSet<OwnerRef> {
    let mut owners = BTreeSet::new();
    if let Ok(mut stmt) = conn.prepare(
        "SELECT owner_kind, owner_id FROM project_owners WHERE project_id = ?1",
    ) && let Ok(rows) = stmt.query_map(params![project_id], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
    }) {
        for r in rows.flatten() {
            match r.0.as_str() {
                "bot" => {
                    owners.insert(OwnerRef::Bot(r.1));
                }
                "team" => {
                    owners.insert(OwnerRef::Team(r.1));
                }
                _ => {}
            }
        }
    }
    owners
}

fn load_task(conn: &rusqlite::Connection, task_id: Uuid) -> Result<ProjectTask, ProjectError> {
    let row = conn
        .query_row(
            "SELECT project_id, title, assigned_bot, status, created_at, updated_at
             FROM project_tasks WHERE task_id = ?1",
            params![task_id.to_string()],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Option<String>>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, String>(5)?,
                ))
            },
        )
        .optional()
        .map_err(|_| ProjectError::TaskNotFound(task_id))?
        .ok_or(ProjectError::TaskNotFound(task_id))?;

    Ok(ProjectTask {
        task_id,
        project_id: Uuid::parse_str(&row.0).unwrap_or_else(|_| Uuid::new_v4()),
        title: row.1,
        assigned_bot: row.2,
        status: str_to_status(&row.3),
        created_at: parse_dt(&row.4),
        updated_at: parse_dt(&row.5),
    })
}

fn safe_join(root: &Path, rel: &str) -> Option<PathBuf> {
    let p = Path::new(rel);
    if p.is_absolute()
        || !p
            .components()
            .all(|c| matches!(c, std::path::Component::Normal(_)))
    {
        return None;
    }
    Some(root.join(p))
}

fn parse_dt(s: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(s)
        .map(|d| d.with_timezone(&Utc))
        .unwrap_or_else(|_| Utc::now())
}

fn status_to_str(s: TaskStatus) -> &'static str {
    match s {
        TaskStatus::Pending => "pending",
        TaskStatus::InProgress => "in_progress",
        TaskStatus::Blocked => "blocked",
        TaskStatus::Done => "done",
    }
}

fn str_to_status(s: &str) -> TaskStatus {
    match s {
        "in_progress" => TaskStatus::InProgress,
        "blocked" => TaskStatus::Blocked,
        "done" => TaskStatus::Done,
        _ => TaskStatus::Pending,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn persists_projects_checkbox_owners_tasks_and_standard_docs() {
        let tmp = tempfile::tempdir().unwrap();
        let proj_dir = tmp.path().join("MyGame");
        let ledger = Arc::new(Mutex::new(SqlLedger::open_in_memory().unwrap()));
        let hub = SqliteProjectHub::new(ledger).unwrap();

        let rec = hub
            .save_project(
                "My Game".into(),
                proj_dir.clone(),
                DocStandardProfile::default(),
            )
            .unwrap();

        // Standard manifest + Markdown spec/index scaffolded non-destructively.
        assert!(proj_dir.join(".catbot-project.toml").exists());
        assert!(proj_dir.join("docs/SPEC.md").exists());
        assert!(proj_dir.join("docs/INDEX.md").exists());

        // Checkbox multi-bot and multi-team ownership.
        hub.set_owner(rec.project_id, OwnerRef::Bot("codemonkey".into()), true)
            .unwrap();
        let with_team = hub
            .set_owner(rec.project_id, OwnerRef::Team("studio".into()), true)
            .unwrap();
        assert!(with_team.has_bot_access("codemonkey", &[]));
        assert!(with_team.has_bot_access("palette", &["studio".into()]));

        // Tasks persist across queries and remain intact after unassigning a bot.
        let task = hub
            .create_task(
                rec.project_id,
                "Render playable side-panel build".into(),
                Some("codemonkey".into()),
            )
            .unwrap();
        let done = hub.set_task_status(task.task_id, TaskStatus::Done).unwrap();
        assert_eq!(done.status, TaskStatus::Done);

        let after_uncheck = hub
            .set_owner(rec.project_id, OwnerRef::Bot("codemonkey".into()), false)
            .unwrap();
        assert!(!after_uncheck.has_bot_access("codemonkey", &[]));
        assert_eq!(hub.list_tasks(rec.project_id).unwrap().len(), 1);
        assert!(proj_dir.join("docs/SPEC.md").exists());
    }
}
