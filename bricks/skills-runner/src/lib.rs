//! Resumable Script Skill Burgers & Skill Finder (`skills.run/v1`, `skills.catalog/v1`).
//!
//! Executes deterministic multi-step workflows inside skills, stores completed step outputs
//! transactionally in SQLite, pauses only on human-decision gates or step failure, and resumes
//! directly from the failed step ("Go on from the failed step") without re-running prior steps.
//! Includes `wrap-api` (HTTP API -> local MCP skill definition) and batched install approvals.
//!
//! - `library`: written skills (`SKILL.md` folders), which bots use them, and the `/name` command.
//! - `steps`: runs one step of a script skill.
//! - `tools`: the bots' side (`bot.tools/v1`): read a skill, offer one, run a script skill.

mod library;
mod steps;
mod tools;

use std::sync::{Arc, Mutex};

use approval_port::{ApprovalDecision, ApprovalPort, ApprovalRequest, ApprovalScope};
use chrono::Utc;
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sql_ledger::{SqlLedger, SqlMigration};
use thiserror::Error;
use uuid::Uuid;

pub use library::{SkillLibrary, WrittenSkill};
pub use tools::SkillTools;

pub const RUN_CONTRACT: &str = "skills.run/v1";
pub const CATALOG_CONTRACT: &str = "skills.catalog/v1";
pub const SQL_BLOCK_ID: &str = "skills";

pub fn migrations() -> Vec<SqlMigration> {
    vec![SqlMigration {
        block_id: SQL_BLOCK_ID.into(),
        revision: 1,
        description: "create skills_registry, skills_runs, skills_step_state, and usage counts"
            .into(),
        sql: "CREATE TABLE IF NOT EXISTS skills_registry (
                  skill_id TEXT PRIMARY KEY,
                  name TEXT NOT NULL,
                  description TEXT NOT NULL,
                  steps_json TEXT NOT NULL,
                  usage_count INTEGER NOT NULL DEFAULT 0,
                  installed_at TEXT NOT NULL
              );
              CREATE TABLE IF NOT EXISTS skills_runs (
                  run_id TEXT PRIMARY KEY,
                  skill_id TEXT NOT NULL REFERENCES skills_registry(skill_id) ON DELETE CASCADE,
                  bot_id TEXT NOT NULL,
                  status TEXT NOT NULL,
                  current_step INTEGER NOT NULL DEFAULT 0,
                  created_at TEXT NOT NULL,
                  updated_at TEXT NOT NULL
              );
              CREATE TABLE IF NOT EXISTS skills_step_state (
                  run_id TEXT NOT NULL REFERENCES skills_runs(run_id) ON DELETE CASCADE,
                  step_index INTEGER NOT NULL,
                  step_name TEXT NOT NULL,
                  status TEXT NOT NULL,
                  output_json TEXT,
                  error_message TEXT,
                  updated_at TEXT NOT NULL,
                  PRIMARY KEY (run_id, step_index)
              );"
            .into(),
    },
    SqlMigration {
        block_id: SQL_BLOCK_ID.into(),
        revision: 2,
        description: "written skills, and which bots get each skill".into(),
        sql: "CREATE TABLE skills_library (
                  name TEXT PRIMARY KEY,
                  enabled INTEGER NOT NULL DEFAULT 0,
                  source TEXT NOT NULL DEFAULT '',
                  bots_json TEXT NOT NULL DEFAULT '[]'
              );
              ALTER TABLE skills_registry ADD COLUMN enabled INTEGER NOT NULL DEFAULT 1;
              ALTER TABLE skills_registry ADD COLUMN bots_json TEXT NOT NULL DEFAULT '[]';"
            .into(),
    }]
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillStep {
    pub name: String,
    pub action: String,
    /// When true, the runner pauses for explicit human judgement before running this step.
    #[serde(default)]
    pub human_gate: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillDefinition {
    pub skill_id: String,
    pub name: String,
    pub description: String,
    pub steps: Vec<SkillStep>,
    #[serde(default)]
    pub usage_count: u64,
}

/// Which bots a script skill was given to, and whether it is on.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Given {
    pub enabled: bool,
    pub bot_ids: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunStatus {
    Running,
    WaitingForHuman,
    Failed,
    Completed,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SkillRunReport {
    pub run_id: Uuid,
    pub skill_id: String,
    pub status: RunStatus,
    pub completed_steps: usize,
    pub failed_step: Option<usize>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HttpEndpointSpec {
    pub tool_name: String,
    pub method: String,
    pub path: String,
    pub summary: String,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum SkillsError {
    #[error("skill '{0}' not found")]
    NotFound(String),
    #[error("skill run '{0}' not found")]
    RunNotFound(Uuid),
    #[error("approval denied: {0}")]
    ApprovalDenied(String),
    #[error("database error: {0}")]
    Db(String),
}

/// Converts an HTTP API specification into a local MCP/skill definition (`wrap-api`).
pub fn wrap_api_to_skill(
    skill_id: &str,
    api_name: &str,
    base_url: &str,
    endpoints: &[HttpEndpointSpec],
) -> SkillDefinition {
    let steps = endpoints
        .iter()
        .map(|ep| SkillStep {
            name: ep.tool_name.clone(),
            action: format!("{} {}{}", ep.method.to_uppercase(), base_url.trim_end_matches('/'), ep.path),
            human_gate: !ep.method.eq_ignore_ascii_case("GET"),
        })
        .collect();
    SkillDefinition {
        skill_id: skill_id.to_string(),
        name: format!("{api_name} (wrapped API)"),
        description: format!("Auto-wrapped local MCP skill for {api_name} at {base_url}"),
        steps,
        usage_count: 0,
    }
}

/// Persistent SQLite-backed resumable Script Skill Runner & Skill Finder.
pub struct SqliteSkillsRunner {
    ledger: Arc<Mutex<SqlLedger>>,
    approval: Arc<dyn ApprovalPort>,
}

impl SqliteSkillsRunner {
    pub fn new(
        ledger: Arc<Mutex<SqlLedger>>,
        approval: Arc<dyn ApprovalPort>,
    ) -> Result<Self, sql_ledger::LedgerError> {
        ledger.lock().unwrap().apply_migrations(&migrations())?;
        Ok(Self { ledger, approval })
    }

    /// Installs one or many skills behind a single batched approval card (`REQ-CORE-029`).
    pub fn batch_install(
        &self,
        bot_id: &str,
        skills: &[SkillDefinition],
    ) -> Result<usize, SkillsError> {
        if skills.is_empty() {
            return Ok(0);
        }
        let names: Vec<&str> = skills.iter().map(|s| s.name.as_str()).collect();
        let req = ApprovalRequest {
            request_id: Uuid::new_v4(),
            bot_id: bot_id.to_string(),
            action_kind: "skills.batch_install".into(),
            summary: format!("Install {} skill(s): {}", skills.len(), names.join(", ")),
            detail: names.join("\n"),
            proposed_scope: ApprovalScope::Once,
        };
        match self.approval.decide(&req) {
            Ok(ApprovalDecision::Allow(_)) => {}
            Ok(ApprovalDecision::Deny { reason }) => {
                return Err(SkillsError::ApprovalDenied(
                    reason.unwrap_or_else(|| "denied".into()),
                ));
            }
            Err(e) => return Err(SkillsError::ApprovalDenied(e.to_string())),
        }

        self.save_scripts(skills)
    }

    /// Saves script skills the person made themselves.
    pub fn save_scripts(&self, skills: &[SkillDefinition]) -> Result<usize, SkillsError> {
        let now = Utc::now().to_rfc3339();
        let mut guard = self.ledger.lock().unwrap();
        let tx = guard
            .connection_mut()
            .transaction()
            .map_err(|e| SkillsError::Db(e.to_string()))?;
        for s in skills {
            let steps_json =
                serde_json::to_string(&s.steps).map_err(|e| SkillsError::Db(e.to_string()))?;
            // Not REPLACE: that would forget the skill's bots and its past runs.
            tx.execute(
                "INSERT INTO skills_registry (skill_id, name, description, steps_json, installed_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT(skill_id) DO UPDATE SET name = ?2, description = ?3, steps_json = ?4, installed_at = ?5",
                params![s.skill_id, s.name, s.description, steps_json, now],
            )
            .map_err(|e| SkillsError::Db(e.to_string()))?;
        }
        tx.commit().map_err(|e| SkillsError::Db(e.to_string()))?;
        Ok(skills.len())
    }

    /// Unified Skill Finder: lists all installed skills with their local usage telemetry.
    pub fn list_skills(&self) -> Result<Vec<SkillDefinition>, SkillsError> {
        let guard = self.ledger.lock().unwrap();
        let mut stmt = guard
            .connection()
            .prepare(
                "SELECT skill_id, name, description, steps_json, usage_count
                 FROM skills_registry ORDER BY usage_count DESC, name ASC",
            )
            .map_err(|e| SkillsError::Db(e.to_string()))?;
        let rows = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, i64>(4)?,
                ))
            })
            .map_err(|e| SkillsError::Db(e.to_string()))?;
        let mut out = Vec::new();
        for row in rows {
            let (skill_id, name, description, steps_json, usage) =
                row.map_err(|e| SkillsError::Db(e.to_string()))?;
            let steps: Vec<SkillStep> = serde_json::from_str(&steps_json).unwrap_or_default();
            out.push(SkillDefinition {
                skill_id,
                name,
                description,
                steps,
                usage_count: usage.max(0) as u64,
            });
        }
        Ok(out)
    }

    /// Starts a new Script Skill Burger run using caller-provided step executor `exec`.
    pub fn start_run<F>(
        &self,
        skill_id: &str,
        bot_id: &str,
        exec: F,
    ) -> Result<SkillRunReport, SkillsError>
    where
        F: FnMut(usize, &SkillStep) -> Result<Value, String>,
    {
        let skill = self.load_skill(skill_id)?;
        let run_id = Uuid::new_v4();
        let now = Utc::now().to_rfc3339();
        {
            let guard = self.ledger.lock().unwrap();
            let conn = guard.connection();
            conn.execute(
                "INSERT INTO skills_runs (run_id, skill_id, bot_id, status, current_step, created_at, updated_at)
                 VALUES (?1, ?2, ?3, 'running', 0, ?4, ?4)",
                params![run_id.to_string(), skill_id, bot_id, now],
            )
            .map_err(|e| SkillsError::Db(e.to_string()))?;
            conn.execute(
                "UPDATE skills_registry SET usage_count = usage_count + 1 WHERE skill_id = ?1",
                params![skill_id],
            )
            .map_err(|e| SkillsError::Db(e.to_string()))?;
        }
        self.execute_from(run_id, &skill, 0, exec)
    }

    /// Resumes a failed or human-paused run directly from the failed/paused step without re-running prior steps.
    pub fn resume_run<F>(&self, run_id: Uuid, exec: F) -> Result<SkillRunReport, SkillsError>
    where
        F: FnMut(usize, &SkillStep) -> Result<Value, String>,
    {
        let (skill_id, start_step) = {
            let guard = self.ledger.lock().unwrap();
            guard
                .connection()
                .query_row(
                    "SELECT skill_id, current_step FROM skills_runs WHERE run_id = ?1",
                    params![run_id.to_string()],
                    |r| Ok((r.get::<_, String>(0)?, r.get::<_, usize>(1)?)),
                )
                .optional()
                .map_err(|e| SkillsError::Db(e.to_string()))?
                .ok_or(SkillsError::RunNotFound(run_id))?
        };
        let skill = self.load_skill(&skill_id)?;
        self.execute_from(run_id, &skill, start_step, exec)
    }

    fn execute_from<F>(
        &self,
        run_id: Uuid,
        skill: &SkillDefinition,
        start_step: usize,
        mut exec: F,
    ) -> Result<SkillRunReport, SkillsError>
    where
        F: FnMut(usize, &SkillStep) -> Result<Value, String>,
    {
        let mut completed = start_step;
        for (idx, step) in skill.steps.iter().enumerate().skip(start_step) {
            let now = Utc::now().to_rfc3339();
            if step.human_gate && idx > start_step {
                let guard = self.ledger.lock().unwrap();
                let _ = guard.connection().execute(
                    "UPDATE skills_runs SET status = 'waiting_for_human', current_step = ?1, updated_at = ?2
                     WHERE run_id = ?3",
                    params![idx as i64, now, run_id.to_string()],
                );
                return Ok(SkillRunReport {
                    run_id,
                    skill_id: skill.skill_id.clone(),
                    status: RunStatus::WaitingForHuman,
                    completed_steps: completed,
                    failed_step: None,
                    error: None,
                });
            }

            match exec(idx, step) {
                Ok(output) => {
                    let guard = self.ledger.lock().unwrap();
                    let conn = guard.connection();
                    let _ = conn.execute(
                        "INSERT OR REPLACE INTO skills_step_state
                         (run_id, step_index, step_name, status, output_json, error_message, updated_at)
                         VALUES (?1, ?2, ?3, 'completed', ?4, NULL, ?5)",
                        params![
                            run_id.to_string(),
                            idx as i64,
                            step.name,
                            output.to_string(),
                            now
                        ],
                    );
                    completed = idx + 1;
                    let _ = conn.execute(
                        "UPDATE skills_runs SET current_step = ?1, updated_at = ?2 WHERE run_id = ?3",
                        params![completed as i64, now, run_id.to_string()],
                    );
                }
                Err(err_msg) => {
                    let guard = self.ledger.lock().unwrap();
                    let conn = guard.connection();
                    let _ = conn.execute(
                        "INSERT OR REPLACE INTO skills_step_state
                         (run_id, step_index, step_name, status, output_json, error_message, updated_at)
                         VALUES (?1, ?2, ?3, 'failed', NULL, ?4, ?5)",
                        params![run_id.to_string(), idx as i64, step.name, err_msg, now],
                    );
                    let _ = conn.execute(
                        "UPDATE skills_runs SET status = 'failed', current_step = ?1, updated_at = ?2
                         WHERE run_id = ?3",
                        params![idx as i64, now, run_id.to_string()],
                    );
                    return Ok(SkillRunReport {
                        run_id,
                        skill_id: skill.skill_id.clone(),
                        status: RunStatus::Failed,
                        completed_steps: completed,
                        failed_step: Some(idx),
                        error: Some(err_msg),
                    });
                }
            }
        }

        let now = Utc::now().to_rfc3339();
        let guard = self.ledger.lock().unwrap();
        let _ = guard.connection().execute(
            "UPDATE skills_runs SET status = 'completed', current_step = ?1, updated_at = ?2
             WHERE run_id = ?3",
            params![completed as i64, now, run_id.to_string()],
        );

        Ok(SkillRunReport {
            run_id,
            skill_id: skill.skill_id.clone(),
            status: RunStatus::Completed,
            completed_steps: completed,
            failed_step: None,
            error: None,
        })
    }

    pub fn given(&self, skill_id: &str) -> Result<Given, SkillsError> {
        let guard = self.ledger.lock().unwrap();
        guard
            .connection()
            .query_row("SELECT enabled, bots_json FROM skills_registry WHERE skill_id = ?1", params![skill_id], |r| {
                Ok(Given { enabled: r.get::<_, i64>(0)? != 0, bot_ids: serde_json::from_str(&r.get::<_, String>(1)?).unwrap_or_default() })
            })
            .optional()
            .map_err(|e| SkillsError::Db(e.to_string()))?
            .ok_or_else(|| SkillsError::NotFound(skill_id.to_string()))
    }

    pub fn set_given(&self, skill_id: &str, given: &Given) -> Result<(), SkillsError> {
        let bots = serde_json::to_string(&given.bot_ids).unwrap_or_default();
        self.change("UPDATE skills_registry SET enabled = ?2, bots_json = ?3 WHERE skill_id = ?1", params![skill_id, given.enabled, bots], skill_id)
    }

    /// Removes a script skill and the notes of its runs.
    pub fn remove_script(&self, skill_id: &str) -> Result<(), SkillsError> {
        {
            let guard = self.ledger.lock().unwrap();
            let _ = guard.connection().execute("DELETE FROM skills_step_state WHERE run_id IN (SELECT run_id FROM skills_runs WHERE skill_id = ?1)", params![skill_id]);
            let _ = guard.connection().execute("DELETE FROM skills_runs WHERE skill_id = ?1", params![skill_id]);
        }
        self.change("DELETE FROM skills_registry WHERE skill_id = ?1", params![skill_id], skill_id)
    }

    fn change(&self, sql: &str, values: impl rusqlite::Params, skill_id: &str) -> Result<(), SkillsError> {
        match self.ledger.lock().unwrap().connection().execute(sql, values) {
            Ok(0) => Err(SkillsError::NotFound(skill_id.to_string())),
            Ok(_) => Ok(()),
            Err(e) => Err(SkillsError::Db(e.to_string())),
        }
    }

    /// Whose run it is, of which skill, the next step, and whether it can go on.
    pub(crate) fn run_info(&self, run_id: Uuid) -> Result<(String, String, usize, bool), SkillsError> {
        let guard = self.ledger.lock().unwrap();
        guard
            .connection()
            .query_row("SELECT bot_id, skill_id, current_step, status FROM skills_runs WHERE run_id = ?1", params![run_id.to_string()], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, matches!(r.get::<_, String>(3)?.as_str(), "failed" | "waiting_for_human")))
            })
            .optional()
            .map_err(|e| SkillsError::Db(e.to_string()))?
            .ok_or(SkillsError::RunNotFound(run_id))
    }

    /// What each finished step of a run said.
    pub(crate) fn outputs(&self, run_id: Uuid) -> String {
        let guard = self.ledger.lock().unwrap();
        let read = || -> rusqlite::Result<Vec<String>> {
            let mut stmt = guard.connection().prepare("SELECT step_name, output_json FROM skills_step_state WHERE run_id = ?1 AND status = 'completed' ORDER BY step_index")?;
            stmt.query_map(params![run_id.to_string()], |r| {
                let output: Value = serde_json::from_str(&r.get::<_, String>(1)?).unwrap_or_default();
                Ok(format!("{}:\n{}", r.get::<_, String>(0)?, output["output"].as_str().unwrap_or_default()))
            })?
            .collect()
        };
        read().unwrap_or_default().join("\n\n")
    }

    pub(crate) fn load_skill(&self, skill_id: &str) -> Result<SkillDefinition, SkillsError> {
        let guard = self.ledger.lock().unwrap();
        let row = guard
            .connection()
            .query_row(
                "SELECT name, description, steps_json, usage_count
                 FROM skills_registry WHERE skill_id = ?1",
                params![skill_id],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, i64>(3)?,
                    ))
                },
            )
            .optional()
            .map_err(|e| SkillsError::Db(e.to_string()))?
            .ok_or_else(|| SkillsError::NotFound(skill_id.to_string()))?;

        Ok(SkillDefinition {
            skill_id: skill_id.to_string(),
            name: row.0,
            description: row.1,
            steps: serde_json::from_str(&row.2).unwrap_or_default(),
            usage_count: row.3.max(0) as u64,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use approval_port::ApprovalError;

    struct AllowAll;
    impl ApprovalPort for AllowAll {
        fn decide(&self, req: &ApprovalRequest) -> Result<ApprovalDecision, ApprovalError> {
            Ok(ApprovalDecision::Allow(req.proposed_scope.clone()))
        }
    }

    #[test]
    fn resumes_from_failed_step_without_rerunning_completed_steps() {
        let ledger = Arc::new(Mutex::new(SqlLedger::open_in_memory().unwrap()));
        let runner = SqliteSkillsRunner::new(ledger, Arc::new(AllowAll)).unwrap();

        let wrapped = wrap_api_to_skill(
            "weather-api",
            "Weather",
            "http://127.0.0.1:9000",
            &[HttpEndpointSpec {
                tool_name: "forecast".into(),
                method: "GET".into(),
                path: "/forecast".into(),
                summary: "Get forecast".into(),
            }],
        );
        let burger = SkillDefinition {
            skill_id: "release-prep".into(),
            name: "Release Prep".into(),
            description: "3-step build burger".into(),
            steps: vec![
                SkillStep {
                    name: "lint".into(),
                    action: "cargo clippy".into(),
                    human_gate: false,
                },
                SkillStep {
                    name: "test".into(),
                    action: "cargo test".into(),
                    human_gate: false,
                },
                SkillStep {
                    name: "pack".into(),
                    action: "package".into(),
                    human_gate: false,
                },
            ],
            usage_count: 0,
        };

        assert_eq!(runner.batch_install("codemonkey", &[wrapped, burger]).unwrap(), 2);

        let mut executed_first_pass = Vec::new();
        let report1 = runner
            .start_run("release-prep", "codemonkey", |idx, step| {
                executed_first_pass.push(step.name.clone());
                if idx == 1 {
                    Err("flaky test".into())
                } else {
                    Ok(serde_json::json!({"ok": true}))
                }
            })
            .unwrap();
        assert_eq!(report1.status, RunStatus::Failed);
        assert_eq!(report1.failed_step, Some(1));
        assert_eq!(executed_first_pass, vec!["lint", "test"]);

        // Resume skips step 0 ("lint") and completes steps 1 ("test") and 2 ("pack").
        let mut executed_resume = Vec::new();
        let report2 = runner
            .resume_run(report1.run_id, |_idx, step| {
                executed_resume.push(step.name.clone());
                Ok(serde_json::json!({"ok": true}))
            })
            .unwrap();
        assert_eq!(report2.status, RunStatus::Completed);
        assert_eq!(executed_resume, vec!["test", "pack"]);

        let skills = runner.list_skills().unwrap();
        assert_eq!(skills[0].skill_id, "release-prep");
        assert_eq!(skills[0].usage_count, 1);
    }
}
