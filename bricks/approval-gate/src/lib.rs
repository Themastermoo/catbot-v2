//! Fail-closed SQLite-backed Approval Gate (`approval.check/v1`, `approval.fence/v1`).
//!
//! Owns the `approval` SQL block (`approval_rules`, `approval_turn_grants`, `approval_budgeted_runs`,
//! and an append-only `approval_audit_log` protected by SQLite triggers against UPDATE/DELETE).

use std::sync::{Arc, Mutex};

use approval_port::{
    ASK_EACH_TIME, ApprovalDecision, ApprovalError, ApprovalPort, ApprovalRequest, ApprovalRulesPort,
    ApprovalScope, KIND_JOIN,
};
use chrono::Utc;
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use sql_ledger::{SqlLedger, SqlMigration};
use uuid::Uuid;

pub const SQL_BLOCK_ID: &str = "approval";

pub fn migrations() -> Vec<SqlMigration> {
    vec![SqlMigration {
        block_id: SQL_BLOCK_ID.into(),
        revision: 1,
        description: "create approval rules, turn grants, budgeted runs, and append-only audit log"
            .into(),
        sql: "CREATE TABLE IF NOT EXISTS approval_rules (
                  bot_id TEXT NOT NULL,
                  action_kind TEXT NOT NULL,
                  created_at TEXT NOT NULL,
                  PRIMARY KEY (bot_id, action_kind)
              );
              CREATE TABLE IF NOT EXISTS approval_turn_grants (
                  turn_id TEXT NOT NULL,
                  bot_id TEXT NOT NULL,
                  action_kind TEXT NOT NULL,
                  created_at TEXT NOT NULL,
                  PRIMARY KEY (turn_id, bot_id, action_kind)
              );
              CREATE TABLE IF NOT EXISTS approval_budgeted_runs (
                  run_id TEXT PRIMARY KEY,
                  bot_id TEXT NOT NULL,
                  action_kind TEXT NOT NULL,
                  max_iterations INTEGER NOT NULL,
                  used_iterations INTEGER NOT NULL DEFAULT 0,
                  active INTEGER NOT NULL DEFAULT 1,
                  created_at TEXT NOT NULL
              );
              CREATE TABLE IF NOT EXISTS approval_audit_log (
                  id INTEGER PRIMARY KEY AUTOINCREMENT,
                  request_id TEXT NOT NULL,
                  bot_id TEXT NOT NULL,
                  action_kind TEXT NOT NULL,
                  summary TEXT NOT NULL,
                  decision TEXT NOT NULL,
                  recorded_at TEXT NOT NULL
              );
              CREATE TRIGGER IF NOT EXISTS trg_audit_no_update
              BEFORE UPDATE ON approval_audit_log
              BEGIN
                  SELECT RAISE(ABORT, 'approval_audit_log is append-only');
              END;
              CREATE TRIGGER IF NOT EXISTS trg_audit_no_delete
              BEFORE DELETE ON approval_audit_log
              BEGIN
                  SELECT RAISE(ABORT, 'approval_audit_log is append-only');
              END;"
            .into(),
    }]
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditEntry {
    pub id: i64,
    pub request_id: String,
    pub bot_id: String,
    pub action_kind: String,
    pub summary: String,
    pub decision: String,
    pub recorded_at: String,
}

/// Persistent fail-closed approval policy engine.
pub struct SqliteApprovalGate {
    ledger: Arc<Mutex<SqlLedger>>,
}

impl SqliteApprovalGate {
    pub fn new(ledger: Arc<Mutex<SqlLedger>>) -> Result<Self, sql_ledger::LedgerError> {
        ledger.lock().unwrap().apply_migrations(&migrations())?;
        Ok(Self { ledger })
    }

    pub fn grant_always(&self, bot_id: &str, action_kind: &str) {
        let guard = self.ledger.lock().unwrap();
        let _ = guard.connection().execute(
            "INSERT OR IGNORE INTO approval_rules (bot_id, action_kind, created_at)
             VALUES (?1, ?2, ?3)",
            params![bot_id, action_kind, Utc::now().to_rfc3339()],
        );
    }

    pub fn grant_for_turn(&self, turn_id: Uuid, bot_id: &str, action_kind: &str) {
        let guard = self.ledger.lock().unwrap();
        let _ = guard.connection().execute(
            "INSERT OR IGNORE INTO approval_turn_grants (turn_id, bot_id, action_kind, created_at)
             VALUES (?1, ?2, ?3, ?4)",
            params![
                turn_id.to_string(),
                bot_id,
                action_kind,
                Utc::now().to_rfc3339()
            ],
        );
    }

    pub fn expire_turn(&self, turn_id: Uuid) {
        let guard = self.ledger.lock().unwrap();
        let _ = guard.connection().execute(
            "DELETE FROM approval_turn_grants WHERE turn_id = ?1",
            params![turn_id.to_string()],
        );
    }

    pub fn grant_budgeted_run(
        &self,
        run_id: Uuid,
        bot_id: &str,
        action_kind: &str,
        max_iterations: u32,
    ) {
        let guard = self.ledger.lock().unwrap();
        let _ = guard.connection().execute(
            "INSERT OR REPLACE INTO approval_budgeted_runs
             (run_id, bot_id, action_kind, max_iterations, used_iterations, active, created_at)
             VALUES (?1, ?2, ?3, ?4, 0, 1, ?5)",
            params![
                run_id.to_string(),
                bot_id,
                action_kind,
                max_iterations,
                Utc::now().to_rfc3339()
            ],
        );
    }

    pub fn stop_budgeted_run(&self, run_id: Uuid) {
        let guard = self.ledger.lock().unwrap();
        let _ = guard.connection().execute(
            "UPDATE approval_budgeted_runs SET active = 0 WHERE run_id = ?1",
            params![run_id.to_string()],
        );
    }

    /// Consumes one iteration from an approved budgeted run, failing closed at the cap.
    pub fn consume_budget(&self, run_id: Uuid) -> Result<u32, ApprovalError> {
        let guard = self.ledger.lock().unwrap();
        let conn = guard.connection();
        let row: Option<(u32, u32, i64)> = conn
            .query_row(
                "SELECT used_iterations, max_iterations, active
                 FROM approval_budgeted_runs WHERE run_id = ?1",
                params![run_id.to_string()],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
            .unwrap_or(None);

        let Some((used, max, active)) = row else {
            return Err(ApprovalError::Unavailable);
        };
        if active == 0 || used >= max {
            return Err(ApprovalError::BudgetExhausted(run_id));
        }
        let next = used + 1;
        let _ = conn.execute(
            "UPDATE approval_budgeted_runs SET used_iterations = ?1 WHERE run_id = ?2",
            params![next, run_id.to_string()],
        );
        Ok(next)
    }

    pub fn recent_audit(&self, limit: usize) -> Vec<AuditEntry> {
        let guard = self.ledger.lock().unwrap();
        let conn = guard.connection();
        let mut out = Vec::new();
        if let Ok(mut stmt) = conn.prepare(
            "SELECT id, request_id, bot_id, action_kind, summary, decision, recorded_at
             FROM approval_audit_log ORDER BY id DESC LIMIT ?1",
        ) && let Ok(rows) = stmt.query_map(params![limit as i64], |r| {
            Ok(AuditEntry {
                id: r.get(0)?,
                request_id: r.get(1)?,
                bot_id: r.get(2)?,
                action_kind: r.get(3)?,
                summary: r.get(4)?,
                decision: r.get(5)?,
                recorded_at: r.get(6)?,
            })
        }) {
            for r in rows.flatten() {
                out.push(r);
            }
        }
        out
    }

    fn record_audit(&self, req: &ApprovalRequest, decision_label: &str) {
        let guard = self.ledger.lock().unwrap();
        let _ = guard.connection().execute(
            "INSERT INTO approval_audit_log
             (request_id, bot_id, action_kind, summary, decision, recorded_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                req.request_id.to_string(),
                req.bot_id,
                req.action_kind,
                req.summary,
                decision_label,
                Utc::now().to_rfc3339()
            ],
        );
    }
}

impl ApprovalPort for SqliteApprovalGate {
    fn decide(&self, req: &ApprovalRequest) -> Result<ApprovalDecision, ApprovalError> {
        // 1. Check permanent AlwaysForBot rule.
        let has_always: bool = {
            let guard = self.ledger.lock().unwrap();
            guard
                .connection()
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM approval_rules WHERE bot_id = ?1 AND action_kind = ?2)",
                    params![req.bot_id, req.action_kind],
                    |r| r.get(0),
                )
                .unwrap_or(false)
        };
        if has_always {
            self.record_audit(req, "allow:always");
            return Ok(ApprovalDecision::Allow(ApprovalScope::AlwaysForBot {
                bot_id: req.bot_id.clone(),
                action_kind: req.action_kind.clone(),
            }));
        }

        // 2. Check turn-scoped grant ("Allow for this request").
        if let ApprovalScope::ForThisRequest { turn_id } = req.proposed_scope {
            let has_turn: bool = {
                let guard = self.ledger.lock().unwrap();
                guard
                    .connection()
                    .query_row(
                        "SELECT EXISTS(SELECT 1 FROM approval_turn_grants
                         WHERE turn_id = ?1 AND bot_id = ?2 AND action_kind = ?3)",
                        params![turn_id.to_string(), req.bot_id, req.action_kind],
                        |r| r.get(0),
                    )
                    .unwrap_or(false)
            };
            if has_turn {
                self.record_audit(req, "allow:turn");
                return Ok(ApprovalDecision::Allow(ApprovalScope::ForThisRequest {
                    turn_id,
                }));
            }
        }

        // 3. Check active budgeted run.
        if let ApprovalScope::BudgetedRun { run_id, .. } = req.proposed_scope {
            match self.consume_budget(run_id) {
                Ok(_) => {
                    self.record_audit(req, "allow:budgeted_run");
                    return Ok(ApprovalDecision::Allow(req.proposed_scope.clone()));
                }
                Err(ApprovalError::BudgetExhausted(_)) => {
                    self.record_audit(req, "deny:budget_exhausted");
                    return Ok(ApprovalDecision::Deny {
                        reason: Some("budgeted run iteration cap reached".into()),
                    });
                }
                Err(_) => {}
            }
        }

        // 4. Fail-closed default when no interactive approval or saved rule exists.
        self.record_audit(req, "deny:default_fail_closed");
        Ok(ApprovalDecision::Deny {
            reason: Some("explicit approval required".into()),
        })
    }
}

impl SqliteApprovalGate {
    fn has(&self, sql: &str, values: &[&str]) -> bool {
        let guard = self.ledger.lock().unwrap();
        guard.connection().query_row(sql, rusqlite::params_from_iter(values), |r| r.get(0)).unwrap_or(false)
    }
}

impl ApprovalRulesPort for SqliteApprovalGate {
    fn allowed(&self, turn_id: Uuid, bot_id: &str, action_kind: &str) -> Option<ApprovalScope> {
        let kinds: Vec<&str> = action_kind.split(KIND_JOIN).collect();
        if kinds.iter().any(|k| k.trim().is_empty() || k.ends_with(ASK_EACH_TIME)) {
            return None;
        }
        let turn = turn_id.to_string();
        let mut for_good = true;
        for kind in kinds {
            if self.has("SELECT EXISTS(SELECT 1 FROM approval_rules WHERE bot_id = ?1 AND action_kind = ?2)", &[bot_id, kind]) {
                continue;
            }
            for_good = false;
            if !self.has(
                "SELECT EXISTS(SELECT 1 FROM approval_turn_grants WHERE turn_id = ?1 AND bot_id = ?2 AND action_kind = ?3)",
                &[&turn, bot_id, kind],
            ) {
                return None;
            }
        }
        Some(if for_good {
            ApprovalScope::AlwaysForBot { bot_id: bot_id.into(), action_kind: action_kind.into() }
        } else {
            ApprovalScope::ForThisRequest { turn_id }
        })
    }

    fn remember(&self, bot_id: &str, action_kind: &str, scope: &ApprovalScope) -> bool {
        let kinds: Vec<&str> = action_kind.split(KIND_JOIN).collect();
        if kinds.iter().any(|k| k.trim().is_empty() || k.ends_with(ASK_EACH_TIME)) {
            return false;
        }
        let now = Utc::now().to_rfc3339();
        let mut guard = self.ledger.lock().unwrap();
        let Ok(tx) = guard.connection_mut().transaction() else { return false };
        for kind in kinds {
            let saved = match scope {
                ApprovalScope::AlwaysForBot { .. } => tx.execute(
                    "INSERT OR IGNORE INTO approval_rules (bot_id, action_kind, created_at) VALUES (?1, ?2, ?3)",
                    params![bot_id, kind, now],
                ),
                ApprovalScope::ForThisRequest { turn_id } => tx.execute(
                    "INSERT OR IGNORE INTO approval_turn_grants (turn_id, bot_id, action_kind, created_at) VALUES (?1, ?2, ?3, ?4)",
                    params![turn_id.to_string(), bot_id, kind, now],
                ),
                _ => return false,
            };
            if saved.is_err() {
                return false;
            }
        }
        tx.commit().is_ok()
    }

    fn forget_turn(&self, turn_id: Uuid) {
        self.expire_turn(turn_id);
    }

    fn record(&self, request_id: Uuid, bot_id: &str, action_kind: &str, summary: &str, decision: &str) -> bool {
        self.ledger
            .lock()
            .unwrap()
            .connection()
            .execute(
                "INSERT INTO approval_audit_log (request_id, bot_id, action_kind, summary, decision, recorded_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![request_id.to_string(), bot_id, action_kind, summary, decision, Utc::now().to_rfc3339()],
            )
            .is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_of_several_commands_needs_a_rule_for_each_and_some_are_never_remembered() {
        let gate = SqliteApprovalGate::new(Arc::new(Mutex::new(SqlLedger::open_in_memory().unwrap()))).unwrap();
        let turn = Uuid::new_v4();
        let always = ApprovalScope::AlwaysForBot { bot_id: "b".into(), action_kind: String::new() };
        assert!(gate.remember("b", "command:ls", &always));
        assert!(gate.allowed(turn, "b", "command:ls").is_some());
        assert!(gate.allowed(turn, "other", "command:ls").is_none());
        assert!(gate.allowed(turn, "b", "command:ls + command:rm").is_none());
        assert!(gate.remember("b", "command:rm", &ApprovalScope::ForThisRequest { turn_id: turn }));
        assert_eq!(gate.allowed(turn, "b", "command:ls + command:rm"), Some(ApprovalScope::ForThisRequest { turn_id: turn }));
        assert!(gate.allowed(Uuid::new_v4(), "b", "command:ls + command:rm").is_none());
        gate.forget_turn(turn);
        assert!(gate.allowed(turn, "b", "command:rm").is_none());
        assert!(!gate.remember("b", "command:sudo!", &always));
        gate.grant_always("b", "command:sudo!");
        assert!(gate.allowed(turn, "b", "command:sudo!").is_none());
    }

    #[test]
    fn enforces_turn_grants_budgeted_caps_and_append_only_audit() {
        let ledger = Arc::new(Mutex::new(SqlLedger::open_in_memory().unwrap()));
        let gate = SqliteApprovalGate::new(Arc::clone(&ledger)).unwrap();

        let turn_id = Uuid::new_v4();
        let req = ApprovalRequest {
            request_id: Uuid::new_v4(),
            bot_id: "codemonkey".into(),
            action_kind: "shell.exec".into(),
            summary: "run cargo test".into(),
            detail: "cargo test".into(),
            proposed_scope: ApprovalScope::ForThisRequest { turn_id },
        };

        // Fails closed by default.
        assert!(matches!(gate.decide(&req).unwrap(), ApprovalDecision::Deny { .. }));

        // Turn-scoped grant allows until expired.
        gate.grant_for_turn(turn_id, "codemonkey", "shell.exec");
        assert!(matches!(gate.decide(&req).unwrap(), ApprovalDecision::Allow(_)));
        gate.expire_turn(turn_id);
        assert!(matches!(gate.decide(&req).unwrap(), ApprovalDecision::Deny { .. }));

        // Budgeted run allows exactly N iterations, then denies.
        let run_id = Uuid::new_v4();
        gate.grant_budgeted_run(run_id, "palette", "studio.render", 2);
        let render_req = ApprovalRequest {
            request_id: Uuid::new_v4(),
            bot_id: "palette".into(),
            action_kind: "studio.render".into(),
            summary: "render concept art".into(),
            detail: "iteration".into(),
            proposed_scope: ApprovalScope::BudgetedRun {
                run_id,
                max_iterations: 2,
                timeout_seconds: 300,
            },
        };
        assert!(matches!(gate.decide(&render_req).unwrap(), ApprovalDecision::Allow(_)));
        assert!(matches!(gate.decide(&render_req).unwrap(), ApprovalDecision::Allow(_)));
        assert!(matches!(gate.decide(&render_req).unwrap(), ApprovalDecision::Deny { .. }));

        // Audit log rejects DELETE and UPDATE via triggers.
        assert!(gate.recent_audit(10).len() >= 6);
        let del_err = ledger
            .lock()
            .unwrap()
            .connection()
            .execute("DELETE FROM approval_audit_log", []);
        assert!(del_err.is_err());
    }
}
