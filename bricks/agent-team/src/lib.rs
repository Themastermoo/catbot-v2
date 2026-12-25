//! Typed Cross-Bot Teamwork & Shared Blackboard (`team.envelope/v1`, `team.blackboard/v1`, `team.inbox/v1`).
//!
//! Replaces V1's fragile `@Name` / `DONE` prose parsing with structured envelopes, scoped
//! blackboard state, versioned room plans, per-bot concurrency caps, mid-turn steering,
//! isolated `/btw` side questions, and a unified Inbox with per-branch Stop.

use std::sync::{Arc, Mutex};

use chrono::Utc;
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sql_ledger::{SqlLedger, SqlMigration};
use team_port::{AgentEnvelope, HandoffKind, HandoffStorePort, NewHandoff, RoomPlanRevision, TeamBusPort, TeamPortError};
use uuid::Uuid;

mod handoffs;

pub const INBOX_CONTRACT: &str = "team.inbox/v1";
pub const SQL_BLOCK_ID: &str = "team";

pub fn migrations() -> Vec<SqlMigration> {
    vec![SqlMigration {
        block_id: SQL_BLOCK_ID.into(),
        revision: 1,
        description: "create team envelopes, blackboard, room plans, steering, btw, and inbox tables"
            .into(),
        sql: "CREATE TABLE IF NOT EXISTS team_branches (
                  task_id TEXT PRIMARY KEY,
                  from_bot TEXT NOT NULL,
                  to_bot TEXT NOT NULL,
                  goal TEXT NOT NULL,
                  status TEXT NOT NULL,
                  summary TEXT,
                  created_at TEXT NOT NULL,
                  updated_at TEXT NOT NULL
              );
              CREATE INDEX IF NOT EXISTS idx_team_branches_to_status
                  ON team_branches(to_bot, status);
              CREATE TABLE IF NOT EXISTS team_blackboard (
                  scope_id TEXT NOT NULL,
                  fact_key TEXT NOT NULL,
                  author_bot TEXT NOT NULL,
                  value_json TEXT NOT NULL,
                  updated_at TEXT NOT NULL,
                  PRIMARY KEY (scope_id, fact_key)
              );
              CREATE TABLE IF NOT EXISTS team_room_plans (
                  room_id TEXT NOT NULL,
                  revision INTEGER NOT NULL,
                  author_bot TEXT NOT NULL,
                  markdown TEXT NOT NULL,
                  created_at TEXT NOT NULL,
                  PRIMARY KEY (room_id, revision)
              );
              CREATE TABLE IF NOT EXISTS team_steers (
                  id INTEGER PRIMARY KEY AUTOINCREMENT,
                  task_id TEXT NOT NULL,
                  message TEXT NOT NULL,
                  consumed INTEGER NOT NULL DEFAULT 0,
                  created_at TEXT NOT NULL
              );
              CREATE TABLE IF NOT EXISTS team_btw_notes (
                  id INTEGER PRIMARY KEY AUTOINCREMENT,
                  thread_id TEXT NOT NULL,
                  question TEXT NOT NULL,
                  answer TEXT,
                  created_at TEXT NOT NULL
              );
              CREATE TABLE IF NOT EXISTS team_inbox (
                  id INTEGER PRIMARY KEY AUTOINCREMENT,
                  kind TEXT NOT NULL,
                  ref_id TEXT NOT NULL,
                  title TEXT NOT NULL,
                  status TEXT NOT NULL,
                  created_at TEXT NOT NULL
              );"
            .into(),
    },
    handoffs::migration()]
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BranchRecord {
    pub task_id: Uuid,
    pub from_bot: String,
    pub to_bot: String,
    pub goal: String,
    pub status: String,
    pub summary: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BlackboardEntry {
    pub scope_id: String,
    pub fact_key: String,
    pub author_bot: String,
    pub value: Value,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InboxItem {
    pub id: i64,
    pub kind: String,
    pub ref_id: String,
    pub title: String,
    pub status: String,
}

/// Persistent typed agent-team coordinator.
pub struct SqliteAgentTeam {
    ledger: Arc<Mutex<SqlLedger>>,
    /// Told when a hand-off comes in, so that the runner need not look for it.
    on_new: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
}

impl SqliteAgentTeam {
    /// `max_concurrent_per_bot` is the cap until the person sets another.
    pub fn new(
        ledger: Arc<Mutex<SqlLedger>>,
        max_concurrent_per_bot: usize,
    ) -> Result<Self, sql_ledger::LedgerError> {
        ledger.lock().unwrap().apply_migrations(&migrations())?;
        let team = Self { ledger, on_new: Mutex::new(None) };
        team.seed_rules(max_concurrent_per_bot.max(1) as u32)?;
        Ok(team)
    }

    /// Calls `told` after each new hand-off.
    pub fn when_new(&self, told: Arc<dyn Fn() + Send + Sync>) {
        *self.on_new.lock().unwrap() = Some(told);
    }

    pub fn active_branches_for_bot(&self, bot_id: &str) -> usize {
        let guard = self.ledger.lock().unwrap();
        guard
            .connection()
            .query_row(
                "SELECT COUNT(*) FROM team_branches
                 WHERE to_bot = ?1 AND status IN ('queued', 'running', 'waiting_for_yes')",
                params![bot_id],
                |r| r.get::<_, usize>(0),
            )
            .unwrap_or(0)
    }

    pub fn list_branches(&self) -> Vec<BranchRecord> {
        let guard = self.ledger.lock().unwrap();
        let mut out = Vec::new();
        if let Ok(mut stmt) = guard.connection().prepare(
            "SELECT task_id, from_bot, to_bot, goal, status, summary
             FROM team_branches ORDER BY created_at DESC",
        ) && let Ok(rows) = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, Option<String>>(5)?,
            ))
        }) {
            for (tid, from_bot, to_bot, goal, status, summary) in rows.flatten() {
                if let Ok(task_id) = Uuid::parse_str(&tid) {
                    out.push(BranchRecord {
                        task_id,
                        from_bot,
                        to_bot,
                        goal,
                        status,
                        summary,
                    });
                }
            }
        }
        out
    }

    /// Stops one running hand-off branch without touching sibling branches.
    pub fn stop_branch(&self, task_id: Uuid) -> bool {
        let guard = self.ledger.lock().unwrap();
        let now = Utc::now().to_rfc3339();
        let changed = guard
            .connection()
            .execute(
                "UPDATE team_branches SET status = 'stopped', updated_at = ?1
                 WHERE task_id = ?2 AND status IN ('queued', 'running', 'waiting_for_yes')",
                params![now, task_id.to_string()],
            )
            .unwrap_or(0);
        if changed > 0 {
            let _ = guard.connection().execute(
                "UPDATE team_inbox SET status = 'stopped' WHERE ref_id = ?1",
                params![task_id.to_string()],
            );
        }
        changed > 0
    }

    /// Writes a scoped structured fact onto the shared task blackboard.
    pub fn put_blackboard(&self, scope_id: &str, fact_key: &str, author_bot: &str, value: Value) {
        let guard = self.ledger.lock().unwrap();
        let _ = guard.connection().execute(
            "INSERT OR REPLACE INTO team_blackboard (scope_id, fact_key, author_bot, value_json, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                scope_id,
                fact_key,
                author_bot,
                value.to_string(),
                Utc::now().to_rfc3339()
            ],
        );
    }

    pub fn read_blackboard(&self, scope_id: &str) -> Vec<BlackboardEntry> {
        let guard = self.ledger.lock().unwrap();
        let mut out = Vec::new();
        if let Ok(mut stmt) = guard.connection().prepare(
            "SELECT fact_key, author_bot, value_json FROM team_blackboard
             WHERE scope_id = ?1 ORDER BY fact_key ASC",
        ) && let Ok(rows) = stmt.query_map(params![scope_id], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        }) {
            for (fact_key, author_bot, val_s) in rows.flatten() {
                let value = serde_json::from_str(&val_s).unwrap_or(Value::Null);
                out.push(BlackboardEntry {
                    scope_id: scope_id.to_string(),
                    fact_key,
                    author_bot,
                    value,
                });
            }
        }
        out
    }

    /// Appends a new versioned room plan revision (never overwriting earlier revisions).
    pub fn publish_room_plan(
        &self,
        room_id: &str,
        author_bot: &str,
        markdown: &str,
    ) -> RoomPlanRevision {
        let guard = self.ledger.lock().unwrap();
        let conn = guard.connection();
        let next_rev: u32 = conn
            .query_row(
                "SELECT COALESCE(MAX(revision), 0) + 1 FROM team_room_plans WHERE room_id = ?1",
                params![room_id],
                |r| r.get(0),
            )
            .unwrap_or(1);
        let _ = conn.execute(
            "INSERT INTO team_room_plans (room_id, revision, author_bot, markdown, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                room_id,
                next_rev,
                author_bot,
                markdown,
                Utc::now().to_rfc3339()
            ],
        );
        RoomPlanRevision {
            room_id: room_id.to_string(),
            revision: next_rev,
            author_bot: author_bot.to_string(),
            markdown: markdown.to_string(),
        }
    }

    pub fn latest_room_plan(&self, room_id: &str) -> Option<RoomPlanRevision> {
        let guard = self.ledger.lock().unwrap();
        guard
            .connection()
            .query_row(
                "SELECT revision, author_bot, markdown FROM team_room_plans
                 WHERE room_id = ?1 ORDER BY revision DESC LIMIT 1",
                params![room_id],
                |r| {
                    Ok(RoomPlanRevision {
                        room_id: room_id.to_string(),
                        revision: r.get(0)?,
                        author_bot: r.get(1)?,
                        markdown: r.get(2)?,
                    })
                },
            )
            .optional()
            .unwrap_or(None)
    }

    /// Forces a mid-turn steer message into an active speaker's queue.
    pub fn queue_steer(&self, task_id: Uuid, message: &str) {
        let guard = self.ledger.lock().unwrap();
        let _ = guard.connection().execute(
            "INSERT INTO team_steers (task_id, message, consumed, created_at) VALUES (?1, ?2, 0, ?3)",
            params![task_id.to_string(), message, Utc::now().to_rfc3339()],
        );
    }

    pub fn drain_steers(&self, task_id: Uuid) -> Vec<String> {
        let mut guard = self.ledger.lock().unwrap();
        let Ok(tx) = guard.connection_mut().transaction() else {
            return Vec::new();
        };
        let mut msgs = Vec::new();
        if let Ok(mut stmt) = tx.prepare(
            "SELECT id, message FROM team_steers
             WHERE task_id = ?1 AND consumed = 0 ORDER BY id ASC",
        ) && let Ok(rows) = stmt.query_map(params![task_id.to_string()], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
        }) {
            for (_, msg) in rows.flatten() {
                msgs.push(msg);
            }
        }
        let _ = tx.execute(
            "UPDATE team_steers SET consumed = 1 WHERE task_id = ?1 AND consumed = 0",
            params![task_id.to_string()],
        );
        let _ = tx.commit();
        msgs
    }

    /// Records an isolated `/btw` side question without altering active branch state.
    pub fn record_btw(&self, thread_id: &str, question: &str, answer: Option<&str>) {
        let guard = self.ledger.lock().unwrap();
        let _ = guard.connection().execute(
            "INSERT INTO team_btw_notes (thread_id, question, answer, created_at)
             VALUES (?1, ?2, ?3, ?4)",
            params![thread_id, question, answer, Utc::now().to_rfc3339()],
        );
    }

    pub fn inbox_items(&self, limit: usize) -> Vec<InboxItem> {
        let guard = self.ledger.lock().unwrap();
        let mut out = Vec::new();
        if let Ok(mut stmt) = guard.connection().prepare(
            "SELECT id, kind, ref_id, title, status FROM team_inbox ORDER BY id DESC LIMIT ?1",
        ) && let Ok(rows) = stmt.query_map(params![limit as i64], |r| {
            Ok(InboxItem {
                id: r.get(0)?,
                kind: r.get(1)?,
                ref_id: r.get(2)?,
                title: r.get(3)?,
                status: r.get(4)?,
            })
        }) {
            for r in rows.flatten() {
                out.push(r);
            }
        }
        out
    }
}

impl TeamBusPort for SqliteAgentTeam {
    fn dispatch(&self, envelope: AgentEnvelope) -> Result<(), TeamPortError> {
        envelope.validate()?;
        let now = Utc::now().to_rfc3339();
        match envelope {
            AgentEnvelope::Delegate {
                task_id,
                from_bot,
                to_bot,
                goal,
                context_slice,
                ..
            } => {
                // The chat it was asked in, when the caller says so: the report goes back there.
                let id_in = |key: &str| context_slice[key].as_str().and_then(|s| Uuid::parse_str(s).ok());
                self.add(NewHandoff {
                    task_id,
                    kind: HandoffKind::Delegate,
                    from_bot: from_bot.clone(),
                    to_bot,
                    goal,
                    context: context_slice.clone(),
                    from_thread: id_in("from_thread"),
                    from_turn: id_in("from_turn"),
                    parent_id: None,
                    root_id: id_in("from_turn").unwrap_or(task_id),
                    depth: 1,
                    thread_id: None,
                })?;
                self.put_blackboard(&task_id.to_string(), "context_slice", &from_bot, context_slice);
            }
            AgentEnvelope::Consult {
                request_id,
                from_bot,
                to_bot,
                question,
            } => {
                let guard = self.ledger.lock().unwrap();
                let _ = guard.connection().execute(
                    "INSERT INTO team_inbox (kind, ref_id, title, status, created_at)
                     VALUES ('consult', ?1, ?2, 'open', ?3)",
                    params![
                        request_id.to_string(),
                        format!("{from_bot} asks {to_bot}: {question}"),
                        now
                    ],
                );
            }
            AgentEnvelope::PublishArtifact {
                task_id,
                from_bot,
                asset_id,
                summary,
            } => {
                self.put_blackboard(
                    &task_id.to_string(),
                    &format!("artifact:{asset_id}"),
                    &from_bot,
                    serde_json::json!({ "asset_id": asset_id, "summary": summary }),
                );
            }
            AgentEnvelope::SignalComplete {
                task_id,
                from_bot,
                summary,
                output,
            } => {
                {
                    let guard = self.ledger.lock().unwrap();
                    let conn = guard.connection();
                    let _ = conn.execute(
                        "UPDATE team_branches SET status = CASE WHEN turn_id IS NULL THEN 'done' ELSE status END,
                             summary = ?1, updated_at = ?2
                         WHERE task_id = ?3 AND status NOT IN ('done', 'failed', 'stopped')",
                        params![summary, now, task_id.to_string()],
                    );
                    let _ = conn.execute(
                        "UPDATE team_inbox SET status = 'done' WHERE ref_id = ?1",
                        params![task_id.to_string()],
                    );
                }
                self.put_blackboard(&task_id.to_string(), "final_output", &from_bot, output);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use team_port::HandoffChange;

    #[test]
    fn enforces_concurrency_cap_blackboard_plans_steering_and_per_branch_stop() {
        let ledger = Arc::new(Mutex::new(SqlLedger::open_in_memory().unwrap()));
        let team = SqliteAgentTeam::new(ledger, 2).unwrap();

        let t1 = Uuid::new_v4();
        let t2 = Uuid::new_v4();
        let t3 = Uuid::new_v4();

        for (tid, goal) in [(t1, "Build shader"), (t2, "Tune lighting")] {
            team.dispatch(AgentEnvelope::Delegate {
                task_id: tid,
                from_bot: "palette".into(),
                to_bot: "codemonkey".into(),
                goal: goal.into(),
                context_slice: serde_json::json!({"priority": "high"}),
                max_steps: Some(4),
            })
            .unwrap();
        }

        // A third one waits in the queue. It is not refused.
        team.dispatch(AgentEnvelope::Delegate {
            task_id: t3,
            from_bot: "gamewright".into(),
            to_bot: "codemonkey".into(),
            goal: "Extra job".into(),
            context_slice: serde_json::json!({}),
            max_steps: None,
        })
        .unwrap();
        assert_eq!(team.claim(2).iter().map(|h| h.task_id).collect::<Vec<_>>(), vec![t1, t2]);
        assert!(team.claim(2).is_empty());

        // Mid-turn steer + isolated /btw + versioned room plans.
        team.queue_steer(t1, "Use warm palette instead");
        assert_eq!(team.drain_steers(t1), vec!["Use warm palette instead"]);
        assert!(team.drain_steers(t1).is_empty());

        team.record_btw("room-studio", "Which shader version?", Some("WGSL"));
        let p1 = team.publish_room_plan("room-studio", "gamewright", "v1 plan");
        let p2 = team.publish_room_plan("room-studio", "palette", "v2 plan");
        assert_eq!((p1.revision, p2.revision), (1, 2));
        assert_eq!(team.latest_room_plan("room-studio").unwrap().markdown, "v2 plan");

        // Stopping t1 frees a slot while t2 keeps running.
        assert!(team.stop_branch(t1));
        assert_eq!(team.claim(2).iter().map(|h| h.task_id).collect::<Vec<_>>(), vec![t3]);
        assert!(team.stop_branch(t3));
        assert_eq!(team.active_branches_for_bot("codemonkey"), 1);
        team.change(t2, HandoffChange { turn_id: Some(None), ..HandoffChange::default() });

        team.dispatch(AgentEnvelope::SignalComplete {
            task_id: t2,
            from_bot: "codemonkey".into(),
            summary: "Lighting tuned".into(),
            output: serde_json::json!({"ok": true}),
        })
        .unwrap();
        assert_eq!(team.active_branches_for_bot("codemonkey"), 0);
        assert!(!team.read_blackboard(&t2.to_string()).is_empty());
        assert_eq!(team.inbox_items(10).len(), 3);
    }
}
