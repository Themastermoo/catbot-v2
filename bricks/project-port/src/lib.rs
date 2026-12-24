//! Native foundation-level project workspace contracts (`project.workspace/v1`, `project.tasks/v1`).
//!
//! Supports saving and opening real filesystem projects, checkbox-style multi-bot and multi-team
//! ownership with instant revocation, in-project task assignment, and Markdown documentation
//! indexing profiles matching the user's standard.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Mutex;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use uuid::Uuid;

pub const WORKSPACE_CONTRACT: &str = "project.workspace/v1";
pub const TASKS_CONTRACT: &str = "project.tasks/v1";

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", content = "id", rename_all = "snake_case")]
pub enum OwnerRef {
    Bot(String),
    Team(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocStandardProfile {
    pub standard_name: String,
    pub spec_rel_path: String,
    pub index_rel_path: String,
    pub enforce_ste: bool,
}

impl Default for DocStandardProfile {
    fn default() -> Self {
        Self {
            standard_name: "VaultCodex-STE".into(),
            spec_rel_path: "docs/SPEC.md".into(),
            index_rel_path: "docs/INDEX.md".into(),
            enforce_ste: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectRecord {
    pub project_id: Uuid,
    pub name: String,
    pub root_path: PathBuf,
    pub owners: BTreeSet<OwnerRef>,
    pub doc_standard: DocStandardProfile,
    pub is_open: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl ProjectRecord {
    pub fn has_access(&self, owner: &OwnerRef) -> bool {
        self.owners.contains(owner)
    }

    pub fn has_bot_access(&self, bot_id: &str, bot_teams: &[String]) -> bool {
        if self.owners.contains(&OwnerRef::Bot(bot_id.to_string())) {
            return true;
        }
        bot_teams
            .iter()
            .any(|t| self.owners.contains(&OwnerRef::Team(t.clone())))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskStatus {
    Pending,
    InProgress,
    Blocked,
    Done,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectTask {
    pub task_id: Uuid,
    pub project_id: Uuid,
    pub title: String,
    pub assigned_bot: Option<String>,
    pub status: TaskStatus,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum ProjectError {
    #[error("project name cannot be empty")]
    EmptyName,
    #[error("project root path '{0}' must be an absolute path")]
    RelativeRootPath(String),
    #[error("project '{0}' not found")]
    NotFound(Uuid),
    #[error("task '{0}' not found")]
    TaskNotFound(Uuid),
    #[error("task title cannot be empty")]
    EmptyTaskTitle,
}

pub trait ProjectWorkspacePort: Send + Sync {
    fn save_project(
        &self,
        name: String,
        root_path: PathBuf,
        doc_standard: DocStandardProfile,
    ) -> Result<ProjectRecord, ProjectError>;
    fn open_project(&self, project_id: Uuid) -> Result<ProjectRecord, ProjectError>;
    fn close_project(&self, project_id: Uuid) -> Result<ProjectRecord, ProjectError>;
    fn set_owner(
        &self,
        project_id: Uuid,
        owner: OwnerRef,
        assigned: bool,
    ) -> Result<ProjectRecord, ProjectError>;
    fn create_task(
        &self,
        project_id: Uuid,
        title: String,
        assigned_bot: Option<String>,
    ) -> Result<ProjectTask, ProjectError>;
    fn assign_task(
        &self,
        task_id: Uuid,
        assigned_bot: Option<String>,
    ) -> Result<ProjectTask, ProjectError>;
    fn list_tasks(&self, project_id: Uuid) -> Result<Vec<ProjectTask>, ProjectError>;
}

/// Thread-safe in-memory reference implementation for contract tests and headless boots.
#[derive(Default)]
pub struct InMemoryProjectHub {
    projects: Mutex<BTreeMap<Uuid, ProjectRecord>>,
    tasks: Mutex<BTreeMap<Uuid, ProjectTask>>,
}

impl ProjectWorkspacePort for InMemoryProjectHub {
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
        let rec = ProjectRecord {
            project_id: Uuid::new_v4(),
            name: trimmed.to_string(),
            root_path,
            owners: BTreeSet::new(),
            doc_standard,
            is_open: true,
            created_at: now,
            updated_at: now,
        };
        self.projects
            .lock()
            .unwrap()
            .insert(rec.project_id, rec.clone());
        Ok(rec)
    }

    fn open_project(&self, project_id: Uuid) -> Result<ProjectRecord, ProjectError> {
        let mut guard = self.projects.lock().unwrap();
        let rec = guard
            .get_mut(&project_id)
            .ok_or(ProjectError::NotFound(project_id))?;
        rec.is_open = true;
        rec.updated_at = Utc::now();
        Ok(rec.clone())
    }

    fn close_project(&self, project_id: Uuid) -> Result<ProjectRecord, ProjectError> {
        let mut guard = self.projects.lock().unwrap();
        let rec = guard
            .get_mut(&project_id)
            .ok_or(ProjectError::NotFound(project_id))?;
        rec.is_open = false;
        rec.updated_at = Utc::now();
        Ok(rec.clone())
    }

    fn set_owner(
        &self,
        project_id: Uuid,
        owner: OwnerRef,
        assigned: bool,
    ) -> Result<ProjectRecord, ProjectError> {
        let mut guard = self.projects.lock().unwrap();
        let rec = guard
            .get_mut(&project_id)
            .ok_or(ProjectError::NotFound(project_id))?;
        if assigned {
            rec.owners.insert(owner);
        } else {
            rec.owners.remove(&owner);
        }
        rec.updated_at = Utc::now();
        Ok(rec.clone())
    }

    fn create_task(
        &self,
        project_id: Uuid,
        title: String,
        assigned_bot: Option<String>,
    ) -> Result<ProjectTask, ProjectError> {
        if !self.projects.lock().unwrap().contains_key(&project_id) {
            return Err(ProjectError::NotFound(project_id));
        }
        let trimmed = title.trim();
        if trimmed.is_empty() {
            return Err(ProjectError::EmptyTaskTitle);
        }
        let now = Utc::now();
        let task = ProjectTask {
            task_id: Uuid::new_v4(),
            project_id,
            title: trimmed.to_string(),
            assigned_bot,
            status: TaskStatus::Pending,
            created_at: now,
            updated_at: now,
        };
        self.tasks.lock().unwrap().insert(task.task_id, task.clone());
        Ok(task)
    }

    fn assign_task(
        &self,
        task_id: Uuid,
        assigned_bot: Option<String>,
    ) -> Result<ProjectTask, ProjectError> {
        let mut guard = self.tasks.lock().unwrap();
        let task = guard
            .get_mut(&task_id)
            .ok_or(ProjectError::TaskNotFound(task_id))?;
        task.assigned_bot = assigned_bot;
        task.updated_at = Utc::now();
        Ok(task.clone())
    }

    fn list_tasks(&self, project_id: Uuid) -> Result<Vec<ProjectTask>, ProjectError> {
        if !self.projects.lock().unwrap().contains_key(&project_id) {
            return Err(ProjectError::NotFound(project_id));
        }
        let tasks = self
            .tasks
            .lock()
            .unwrap()
            .values()
            .filter(|t| t.project_id == project_id)
            .cloned()
            .collect();
        Ok(tasks)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checkbox_ownership_toggles_access_and_preserves_tasks() {
        let hub = InMemoryProjectHub::default();
        let proj = hub
            .save_project(
                "Space Arcade".into(),
                PathBuf::from("/home/user/Projects/SpaceArcade"),
                DocStandardProfile::default(),
            )
            .unwrap();

        // Assign two bots and one team via checkboxes.
        hub.set_owner(proj.project_id, OwnerRef::Bot("codemonkey".into()), true)
            .unwrap();
        hub.set_owner(proj.project_id, OwnerRef::Bot("palette".into()), true)
            .unwrap();
        let updated = hub
            .set_owner(proj.project_id, OwnerRef::Team("studio".into()), true)
            .unwrap();

        assert!(updated.has_bot_access("codemonkey", &[]));
        assert!(updated.has_bot_access("gamewright", &["studio".into()]));

        // Assign and unassign a task inside the project.
        let task = hub
            .create_task(
                proj.project_id,
                "Build playable HTML5 prototype".into(),
                Some("codemonkey".into()),
            )
            .unwrap();
        assert_eq!(task.assigned_bot.as_deref(), Some("codemonkey"));

        // Uncheck codemonkey -> access revokes immediately without deleting project tasks.
        let revoked = hub
            .set_owner(proj.project_id, OwnerRef::Bot("codemonkey".into()), false)
            .unwrap();
        assert!(!revoked.has_bot_access("codemonkey", &[]));
        assert_eq!(hub.list_tasks(proj.project_id).unwrap().len(), 1);

        let unassigned = hub.assign_task(task.task_id, None).unwrap();
        assert_eq!(unassigned.assigned_bot, None);
    }
}
