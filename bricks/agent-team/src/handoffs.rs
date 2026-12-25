//! Hand-offs as records (`team.handoffs/v1`): the queue that `team-runner` works through.

use rusqlite::{OptionalExtension, Row, TransactionBehavior, params};
use sql_ledger::{LedgerError, SqlMigration};
use team_port::{
    Handoff, HandoffChange, HandoffKind, HandoffRules, HandoffRulesPort, HandoffState,
    HandoffStorePort, NewHandoff, TeamPortError,
};
use uuid::Uuid;

use crate::{SQL_BLOCK_ID, SqliteAgentTeam};

/// The most work one bot can have waiting. More than this is a loop, not a plan.
const QUEUE_MAX: i64 = 50;

/// Nothing ran a hand-off before this revision, so each old "running" row is one that never
/// started. They are closed here: they would hold their bot's places for ever.
pub(crate) fn migration() -> SqlMigration {
    SqlMigration {
        block_id: SQL_BLOCK_ID.into(),
        revision: 2,
        description: "hand-offs that run: chat, turn, chain, report; close the ones that never started".into(),
        sql: "ALTER TABLE team_branches ADD COLUMN kind TEXT NOT NULL DEFAULT 'delegate';
              ALTER TABLE team_branches ADD COLUMN context_json TEXT NOT NULL DEFAULT 'null';
              ALTER TABLE team_branches ADD COLUMN depth INTEGER NOT NULL DEFAULT 1;
              ALTER TABLE team_branches ADD COLUMN root_id TEXT;
              ALTER TABLE team_branches ADD COLUMN parent_id TEXT;
              ALTER TABLE team_branches ADD COLUMN from_thread TEXT;
              ALTER TABLE team_branches ADD COLUMN from_turn TEXT;
              ALTER TABLE team_branches ADD COLUMN thread_id TEXT;
              ALTER TABLE team_branches ADD COLUMN turn_id TEXT;
              ALTER TABLE team_branches ADD COLUMN error TEXT;
              ALTER TABLE team_branches ADD COLUMN can_retry INTEGER NOT NULL DEFAULT 0;
              ALTER TABLE team_branches ADD COLUMN reported INTEGER NOT NULL DEFAULT 1;
              CREATE INDEX IF NOT EXISTS idx_team_branches_root ON team_branches(root_id);
              CREATE INDEX IF NOT EXISTS idx_team_branches_turn ON team_branches(turn_id);
              CREATE TABLE IF NOT EXISTS team_rules (
                  id INTEGER PRIMARY KEY CHECK (id = 1),
                  rules_json TEXT NOT NULL
              );
              UPDATE team_inbox SET status = 'stopped'
                  WHERE ref_id IN (SELECT task_id FROM team_branches WHERE status = 'running');
              UPDATE team_branches SET status = 'stopped',
                  error = 'This never started: an earlier version of Catbot could not run hand-offs.'
                  WHERE status = 'running';"
            .into(),
    }
}

const COLUMNS: &str = "task_id, kind, from_bot, to_bot, goal, context_json, status, depth, root_id, parent_id,
    from_thread, from_turn, thread_id, turn_id, summary, error, can_retry, reported, created_at, updated_at";

fn now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Micros, true)
}

fn id(row: &Row<'_>, at: usize) -> rusqlite::Result<Option<Uuid>> {
    Ok(row.get::<_, Option<String>>(at)?.and_then(|s| Uuid::parse_str(&s).ok()))
}

fn read(row: &Row<'_>) -> rusqlite::Result<Handoff> {
    let task_id = id(row, 0)?.unwrap_or_default();
    Ok(Handoff {
        task_id,
        kind: if row.get::<_, String>(1)? == "consult" { HandoffKind::Consult } else { HandoffKind::Delegate },
        from_bot: row.get(2)?,
        to_bot: row.get(3)?,
        goal: row.get(4)?,
        context: serde_json::from_str(&row.get::<_, String>(5)?).unwrap_or_default(),
        state: HandoffState::parse(&row.get::<_, String>(6)?),
        depth: row.get(7)?,
        root_id: id(row, 8)?.unwrap_or(task_id),
        parent_id: id(row, 9)?,
        from_thread: id(row, 10)?,
        from_turn: id(row, 11)?,
        thread_id: id(row, 12)?,
        turn_id: id(row, 13)?,
        report: row.get(14)?,
        error: row.get(15)?,
        can_retry: row.get(16)?,
        reported: row.get(17)?,
        created_at: row.get(18)?,
        updated_at: row.get(19)?,
    })
}

fn failed(e: impl std::fmt::Display) -> TeamPortError {
    TeamPortError::Store(e.to_string())
}

impl SqliteAgentTeam {
    pub(crate) fn seed_rules(&self, per_bot: u32) -> Result<(), LedgerError> {
        let rules = HandoffRules { per_bot, ..HandoffRules::default() };
        self.ledger.lock().unwrap().connection().execute(
            "INSERT OR IGNORE INTO team_rules (id, rules_json) VALUES (1, ?1)",
            params![serde_json::to_string(&rules).unwrap_or_default()],
        )?;
        Ok(())
    }

    fn some_handoffs(&self, tail: &str, args: impl rusqlite::Params) -> Vec<Handoff> {
        let guard = self.ledger.lock().unwrap();
        let Ok(mut stmt) = guard.connection().prepare(&format!("SELECT {COLUMNS} FROM team_branches {tail}")) else {
            return Vec::new();
        };
        let Ok(rows) = stmt.query_map(args, read) else { return Vec::new() };
        rows.flatten().collect()
    }
}

impl HandoffRulesPort for SqliteAgentTeam {
    fn rules(&self) -> HandoffRules {
        let guard = self.ledger.lock().unwrap();
        guard
            .connection()
            .query_row("SELECT rules_json FROM team_rules WHERE id = 1", [], |r| r.get::<_, String>(0))
            .ok()
            .and_then(|s| serde_json::from_str::<HandoffRules>(&s).ok())
            .unwrap_or_default()
            .checked()
    }
}

impl HandoffStorePort for SqliteAgentTeam {
    fn set_rules(&self, rules: HandoffRules) -> Result<HandoffRules, TeamPortError> {
        let rules = rules.checked();
        self.ledger
            .lock()
            .unwrap()
            .connection()
            .execute(
                "INSERT OR REPLACE INTO team_rules (id, rules_json) VALUES (1, ?1)",
                params![serde_json::to_string(&rules).map_err(failed)?],
            )
            .map_err(failed)?;
        Ok(rules)
    }

    fn add(&self, new: NewHandoff) -> Result<Handoff, TeamPortError> {
        if new.from_bot == new.to_bot {
            return Err(TeamPortError::SelfDelegation(new.from_bot));
        }
        if new.goal.trim().is_empty() {
            return Err(TeamPortError::EmptyPayload);
        }
        {
            let guard = self.ledger.lock().unwrap();
            let conn = guard.connection();
            let waiting: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM team_branches WHERE to_bot = ?1 AND status = 'queued'",
                    params![new.to_bot],
                    |r| r.get(0),
                )
                .map_err(failed)?;
            if waiting >= QUEUE_MAX {
                return Err(TeamPortError::ConcurrencyCapReached(new.to_bot));
            }
            let at = now();
            let text = |id: Option<Uuid>| id.map(|i| i.to_string());
            conn.execute(
                "INSERT INTO team_branches (task_id, kind, from_bot, to_bot, goal, context_json, status, depth, root_id,
                     parent_id, from_thread, from_turn, thread_id, reported, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'queued', ?7, ?8, ?9, ?10, ?11, ?12, 0, ?13, ?13)",
                params![
                    new.task_id.to_string(),
                    if new.kind == HandoffKind::Consult { "consult" } else { "delegate" },
                    new.from_bot,
                    new.to_bot,
                    new.goal.trim(),
                    new.context.to_string(),
                    new.depth,
                    new.root_id.to_string(),
                    text(new.parent_id),
                    text(new.from_thread),
                    text(new.from_turn),
                    text(new.thread_id),
                    at,
                ],
            )
            .map_err(failed)?;
            conn.execute(
                "INSERT INTO team_inbox (kind, ref_id, title, status, created_at) VALUES ('handoff', ?1, ?2, 'queued', ?3)",
                params![new.task_id.to_string(), format!("{} -> {}: {}", new.from_bot, new.to_bot, new.goal.trim()), at],
            )
            .map_err(failed)?;
        }
        let told = self.on_new.lock().unwrap().clone();
        if let Some(told) = told {
            told();
        }
        self.get(new.task_id).ok_or_else(|| failed("it was not kept"))
    }

    fn get(&self, task_id: Uuid) -> Option<Handoff> {
        self.some_handoffs("WHERE task_id = ?1", params![task_id.to_string()]).pop()
    }

    fn by_turn(&self, turn_id: Uuid) -> Option<Handoff> {
        self.some_handoffs("WHERE turn_id = ?1", params![turn_id.to_string()]).pop()
    }

    fn list(&self, limit: usize) -> Vec<Handoff> {
        self.some_handoffs("ORDER BY created_at DESC LIMIT ?1", params![limit as i64])
    }

    fn of_root(&self, root_id: Uuid) -> Vec<Handoff> {
        self.some_handoffs("WHERE root_id = ?1 ORDER BY created_at", params![root_id.to_string()])
    }

    fn unsettled(&self) -> Vec<Handoff> {
        self.some_handoffs("WHERE status IN ('queued', 'running', 'waiting_for_yes') OR reported = 0 ORDER BY created_at", [])
    }

    fn claim(&self, per_bot: u32) -> Vec<Handoff> {
        let mut taken = Vec::new();
        let outcome = (|| -> rusqlite::Result<()> {
            let mut guard = self.ledger.lock().unwrap();
            let tx = guard.connection_mut().transaction_with_behavior(TransactionBehavior::Immediate)?;
            loop {
                // One that waits for hand-offs of its own has no turn, and holds no place.
                let next: Option<String> = tx
                    .query_row(
                        "SELECT q.task_id FROM team_branches q WHERE q.status = 'queued' AND
                             (SELECT COUNT(*) FROM team_branches r WHERE r.to_bot = q.to_bot
                                 AND r.status IN ('running', 'waiting_for_yes') AND r.turn_id IS NOT NULL) < ?1
                         ORDER BY q.created_at, q.rowid LIMIT 1",
                        params![per_bot],
                        |r| r.get(0),
                    )
                    .optional()?;
                let Some(next) = next else { break };
                tx.execute(
                    "UPDATE team_branches SET status = 'running', turn_id = ?1, updated_at = ?2 WHERE task_id = ?3",
                    params![Uuid::new_v4().to_string(), now(), next],
                )?;
                tx.execute("UPDATE team_inbox SET status = 'running' WHERE ref_id = ?1", params![next])?;
                taken.push(next);
            }
            tx.commit()
        })();
        // Rolled back: nothing was taken.
        if outcome.is_err() {
            return Vec::new();
        }
        taken.iter().filter_map(|t| self.get(Uuid::parse_str(t).ok()?)).collect()
    }

    fn change(&self, task_id: Uuid, change: HandoffChange) -> Option<Handoff> {
        let current = self.get(task_id)?;
        if let Some(state) = change.state
            && current.state.ended()
            && state != HandoffState::Queued
        {
            return None;
        }
        {
            let guard = self.ledger.lock().unwrap();
            let conn = guard.connection();
            let state = change.state.unwrap_or(current.state).as_str();
            // The state is checked again in the statement: a Stop can come between.
            let changed = conn
                .execute(
                    "UPDATE team_branches SET status = ?1, thread_id = ?2, turn_id = ?3, summary = ?4, error = ?5,
                         can_retry = ?6, reported = ?7, updated_at = ?8
                     WHERE task_id = ?9 AND status = ?10",
                    params![
                        state,
                        change.thread_id.or(current.thread_id).map(|i| i.to_string()),
                        change.turn_id.unwrap_or(current.turn_id).map(|i| i.to_string()),
                        change.report.or(current.report),
                        change.error.unwrap_or(current.error),
                        change.can_retry.unwrap_or(current.can_retry),
                        change.reported.unwrap_or(current.reported),
                        now(),
                        task_id.to_string(),
                        current.state.as_str(),
                    ],
                )
                .unwrap_or(0);
            if changed == 0 {
                return None;
            }
            let _ = conn.execute("UPDATE team_inbox SET status = ?1 WHERE ref_id = ?2", params![state, task_id.to_string()]);
        }
        self.get(task_id)
    }

    fn queue_words(&self, task_id: Uuid, text: &str) {
        self.queue_steer(task_id, text);
    }

    fn take_words(&self, task_id: Uuid) -> Vec<String> {
        self.drain_steers(task_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    #[test]
    fn rows_that_never_ran_are_closed_when_the_database_is_upgraded() {
        let ledger = Arc::new(Mutex::new(sql_ledger::SqlLedger::open_in_memory().unwrap()));
        let old = Uuid::new_v4();
        {
            let mut guard = ledger.lock().unwrap();
            guard.apply_migrations(&crate::migrations()[..1]).unwrap();
            guard
                .connection()
                .execute(
                    "INSERT INTO team_branches VALUES (?1, 'a', 'b', 'old job', 'running', NULL, 't', 't')",
                    params![old.to_string()],
                )
                .unwrap();
            guard
                .connection()
                .execute(
                    "INSERT INTO team_branches VALUES (?1, 'a', 'b', 'finished', 'done', 'yes', 't', 't')",
                    params![Uuid::new_v4().to_string()],
                )
                .unwrap();
        }
        let team = SqliteAgentTeam::new(ledger, 2).unwrap();
        let row = team.get(old).unwrap();
        assert_eq!(row.state, HandoffState::Stopped);
        assert!(row.error.unwrap().contains("never started"));
        assert!(team.unsettled().is_empty(), "nothing old is reported or run again");
        assert_eq!(team.active_branches_for_bot("b"), 0);
        assert_eq!(team.list(10).iter().filter(|h| h.state == HandoffState::Done).count(), 1);
    }
}
