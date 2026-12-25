//! Schedules (`schedules.jobs/v1`) and messages for later (`schedules.messages/v1`).
//!
//! A schedule asks a bot for something at set times, in the person's own time zone. Each one has a
//! chat of its own; `job.run/v1` runs it. A time that passed while Catbot was closed or the computer
//! slept runs once when Catbot is back, however many were missed.

use std::sync::{Arc, Mutex};

use chrono::{DateTime, SecondsFormat, Utc};
use crew_port::{ChannelSayPort, CrewLinks, JobRun, JobRunPort, JobStart, News, NewsKind};
use rusqlite::{OptionalExtension, Row, TransactionBehavior, params};
use serde::Serialize;
use serde_json::{Value, json};
use sql_ledger::{LedgerError, SqlLedger, SqlMigration};
use turn_port::TurnOrigin;
use uuid::Uuid;

mod cron;
mod messages;
mod tools;
mod when;

pub use messages::{MessageState, ScheduledMessage};
pub use when::{When, parse_at, zone};

pub const JOBS_CONTRACT: &str = "schedules.jobs/v1";
pub const MESSAGES_CONTRACT: &str = "schedules.messages/v1";
pub const SQL_BLOCK_ID: &str = "schedules";
const MOST_PER_BOT: i64 = 50;

pub fn migrations() -> Vec<SqlMigration> {
    vec![SqlMigration {
        block_id: SQL_BLOCK_ID.into(),
        revision: 1,
        description: "schedules and messages for later".into(),
        sql: "CREATE TABLE IF NOT EXISTS schedules_jobs (
                  id TEXT PRIMARY KEY,
                  name TEXT NOT NULL,
                  bot_id TEXT NOT NULL,
                  prompt TEXT NOT NULL,
                  when_json TEXT NOT NULL,
                  time_zone TEXT NOT NULL,
                  enabled INTEGER NOT NULL DEFAULT 1,
                  next_at TEXT,
                  problem TEXT,
                  created_by TEXT NOT NULL DEFAULT 'person',
                  created_at TEXT NOT NULL
              );
              CREATE INDEX IF NOT EXISTS idx_schedules_jobs_due ON schedules_jobs(enabled, next_at);
              CREATE TABLE IF NOT EXISTS schedules_messages (
                  id TEXT PRIMARY KEY,
                  bot_id TEXT,
                  thread_id TEXT,
                  channel_id TEXT,
                  text TEXT NOT NULL,
                  at TEXT NOT NULL,
                  state TEXT NOT NULL,
                  late INTEGER NOT NULL DEFAULT 0,
                  sent_at TEXT,
                  error TEXT,
                  created_at TEXT NOT NULL
              );
              CREATE INDEX IF NOT EXISTS idx_schedules_messages_due ON schedules_messages(state, at);"
            .into(),
    }]
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Schedule {
    pub id: Uuid,
    pub name: String,
    pub bot_id: String,
    pub prompt: String,
    pub when: When,
    pub time_zone: String,
    pub enabled: bool,
    /// UTC. None: it does not run again.
    pub next_at: Option<String>,
    /// Why it could not start last time.
    pub problem: Option<String>,
    /// "person", or the bot that made it.
    pub created_by: String,
    pub created_at: String,
}

pub(crate) struct Inner {
    ledger: Arc<Mutex<SqlLedger>>,
    links: CrewLinks,
    jobs: Arc<dyn JobRunPort>,
    channels: Option<Arc<dyn ChannelSayPort>>,
    started: DateTime<Utc>,
}

#[derive(Clone)]
pub struct Schedules {
    pub(crate) inner: Arc<Inner>,
}

/// One width for all, so that text order is time order.
pub(crate) fn stamp(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// This computer's own time zone.
pub fn home_zone() -> String {
    iana_time_zone::get_timezone().ok().filter(|z| zone(z).is_ok()).unwrap_or_else(|| "UTC".into())
}

const COLUMNS: &str = "id, name, bot_id, prompt, when_json, time_zone, enabled, next_at, problem, created_by, created_at";

fn read(row: &Row<'_>) -> rusqlite::Result<Option<Schedule>> {
    let Ok(when) = serde_json::from_str(&row.get::<_, String>(4)?) else { return Ok(None) };
    Ok(Some(Schedule {
        id: Uuid::parse_str(&row.get::<_, String>(0)?).unwrap_or_default(),
        name: row.get(1)?,
        bot_id: row.get(2)?,
        prompt: row.get(3)?,
        when,
        time_zone: row.get(5)?,
        enabled: row.get(6)?,
        next_at: row.get(7)?,
        problem: row.get(8)?,
        created_by: row.get(9)?,
        created_at: row.get(10)?,
    }))
}

impl Schedules {
    pub fn new(
        ledger: Arc<Mutex<SqlLedger>>,
        links: CrewLinks,
        jobs: Arc<dyn JobRunPort>,
        channels: Option<Arc<dyn ChannelSayPort>>,
    ) -> Result<Self, LedgerError> {
        ledger.lock().unwrap().apply_migrations(&migrations())?;
        let me = Self { inner: Arc::new(Inner { ledger, links, jobs, channels, started: Utc::now() }) };
        me.mark_cut_off_messages();
        Ok(me)
    }

    fn some(&self, tail: &str, args: impl rusqlite::Params) -> Vec<Schedule> {
        let guard = self.inner.ledger.lock().unwrap();
        let Ok(mut stmt) = guard.connection().prepare(&format!("SELECT {COLUMNS} FROM schedules_jobs {tail}")) else { return Vec::new() };
        let Ok(rows) = stmt.query_map(args, read) else { return Vec::new() };
        rows.flatten().flatten().collect()
    }

    pub fn list(&self) -> Vec<Schedule> {
        self.some("ORDER BY next_at IS NULL, next_at, name", [])
    }

    pub fn get(&self, id: Uuid) -> Option<Schedule> {
        self.some("WHERE id = ?1", params![id.to_string()]).pop()
    }

    /// As the page lists it: with words for when, and its last run.
    pub fn shown(&self, s: &Schedule) -> Value {
        let mut out = json!(s);
        out["when_text"] = json!(zone(&s.time_zone).map(|z| s.when.words(z)).unwrap_or_default());
        out["thread_id"] = json!(self.inner.jobs.chat_of(s.id));
        out["last_run"] = json!(self.inner.jobs.runs(s.id, 1).pop());
        out
    }

    pub fn runs(&self, id: Uuid) -> Vec<JobRun> {
        self.inner.jobs.runs(id, 50)
    }

    fn changed(&self, s: &Schedule) {
        self.inner.links.events.publish("schedule.changed", json!({ "schedule": self.shown(s) }));
    }

    /// `{name, bot_id, prompt, when, time_zone?, enabled?}`. `by` is "person" or a bot's id.
    pub fn create(&self, body: &Value, by: &str, now: DateTime<Utc>) -> Result<Schedule, String> {
        let blank = Schedule {
            id: Uuid::new_v4(),
            name: String::new(),
            bot_id: String::new(),
            prompt: String::new(),
            when: When::Once { at: String::new() },
            time_zone: home_zone(),
            enabled: true,
            next_at: None,
            problem: None,
            created_by: by.into(),
            created_at: stamp(now),
        };
        if body["when"].is_null() {
            return Err("Say when it should run.".into());
        }
        let s = self.filled(blank, body, now)?;
        if by != "person" {
            let guard = self.inner.ledger.lock().unwrap();
            let has: i64 = guard
                .connection()
                .query_row("SELECT COUNT(*) FROM schedules_jobs WHERE bot_id = ?1", params![s.bot_id], |r| r.get(0))
                .unwrap_or(0);
            if has >= MOST_PER_BOT {
                return Err(format!("{MOST_PER_BOT} schedules is the most for one bot. Delete one first."));
            }
        }
        self.keep(&s)?;
        Ok(s)
    }

    /// Any of the fields that `create` takes.
    pub fn update(&self, id: Uuid, body: &Value, now: DateTime<Utc>) -> Result<Schedule, String> {
        let s = self.get(id).ok_or("There is no such schedule.")?;
        let s = self.filled(s, body, now)?;
        self.keep(&s)?;
        if !s.enabled {
            self.inner.links.news.settle(&format!("job:{id}"));
        }
        Ok(s)
    }

    fn filled(&self, mut s: Schedule, body: &Value, now: DateTime<Utc>) -> Result<Schedule, String> {
        if let Some(name) = body["name"].as_str() {
            s.name = crew_port::one_line(name);
        }
        if let Some(prompt) = body["prompt"].as_str() {
            s.prompt = prompt.trim().into();
        }
        if let Some(bot) = body["bot_id"].as_str() {
            s.bot_id = bot.trim().into();
        }
        if let Some(on) = body["enabled"].as_bool() {
            s.enabled = on;
        }
        if s.name.is_empty() || s.name.chars().count() > 80 {
            return Err("Give it a name of 1 to 80 characters.".into());
        }
        if s.prompt.is_empty() || s.prompt.len() > 20_000 {
            return Err("Say what the bot should do, in at most 20,000 characters.".into());
        }
        if self.inner.links.crew.bot(&s.bot_id).is_none() {
            return Err("Choose one of your bots.".into());
        }
        if let Some(name) = body["time_zone"].as_str().filter(|z| !z.trim().is_empty()) {
            s.time_zone = zone(name)?.name().into();
        }
        let tz = zone(&s.time_zone)?;
        if !body["when"].is_null() {
            s.when = When::read(&body["when"], now)?;
            s.when.check(tz)?;
        }
        s.problem = None;
        s.next_at = if s.enabled { s.when.next_after(now, tz).map(stamp) } else { None };
        if s.enabled && s.next_at.is_none() {
            return Err("That time has passed. Choose a later one.".into());
        }
        Ok(s)
    }

    fn keep(&self, s: &Schedule) -> Result<(), String> {
        self.inner
            .ledger
            .lock()
            .unwrap()
            .connection()
            .execute(
                &format!("INSERT OR REPLACE INTO schedules_jobs ({COLUMNS}) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)"),
                params![
                    s.id.to_string(),
                    s.name,
                    s.bot_id,
                    s.prompt,
                    json!(s.when).to_string(),
                    s.time_zone,
                    s.enabled,
                    s.next_at,
                    s.problem,
                    s.created_by,
                    s.created_at
                ],
            )
            .map_err(|e| format!("Catbot could not save it: {e}"))?;
        self.changed(s);
        Ok(())
    }

    /// Its chat stays.
    pub fn delete(&self, id: Uuid) -> bool {
        let gone = self
            .inner
            .ledger
            .lock()
            .unwrap()
            .connection()
            .execute("DELETE FROM schedules_jobs WHERE id = ?1", params![id.to_string()])
            .unwrap_or(0)
            > 0;
        if gone {
            self.inner.jobs.forget(id);
            self.inner.links.events.publish("schedule.changed", json!({ "deleted": id }));
        }
        gone
    }

    /// Takes over a job that an older version kept (it had only a time and an interval).
    #[allow(clippy::too_many_arguments)]
    pub fn import(&self, id: Uuid, name: &str, bot_id: &str, prompt: &str, next: DateTime<Utc>, every_seconds: Option<i64>, enabled: bool) -> Result<(), String> {
        let when = match every_seconds {
            Some(secs) => When::Every {
                minutes: u32::try_from(secs / 60).unwrap_or(u32::MAX).clamp(5, 31 * 24 * 60),
                start: Some(stamp(next)),
                days: None,
                from: None,
                to: None,
            },
            None => When::Once { at: stamp(next) },
        };
        self.keep(&Schedule {
            id,
            name: name.into(),
            bot_id: bot_id.into(),
            prompt: prompt.into(),
            when,
            time_zone: home_zone(),
            enabled,
            next_at: enabled.then(|| stamp(next)),
            problem: None,
            created_by: "person".into(),
            created_at: stamp(Utc::now()),
        })
    }

    pub fn run_now(&self, id: Uuid) -> Result<JobRun, String> {
        let s = self.get(id).ok_or("There is no such schedule.")?;
        self.start(&s, "manual", None)
    }

    pub fn stop(&self, id: Uuid) -> bool {
        self.inner.jobs.stop(id)
    }

    fn start(&self, s: &Schedule, source: &str, due: Option<String>) -> Result<JobRun, String> {
        let how = if source == "manual" {
            "run by hand".into()
        } else {
            zone(&s.time_zone).map(|z| s.when.words(z)).unwrap_or_default()
        };
        self.inner.jobs.start(JobStart {
            job_id: s.id,
            kind: "schedule".into(),
            name: s.name.clone(),
            bot_id: s.bot_id.clone(),
            text: format!("Schedule \"{}\" ({how}):\n\n{}", s.name, s.prompt),
            source: source.into(),
            scheduled_for: due,
            origin: TurnOrigin::Schedule { job_id: s.id },
            thread_id: None,
        })
    }

    /// Starts all that is due. Call it on a timer. Before chat is ready nothing is taken, so nothing
    /// is lost.
    pub fn tick(&self, now: DateTime<Utc>) {
        if !self.inner.links.turns.ready() {
            return;
        }
        for (s, due) in self.claim(now) {
            if let Err(why) = self.start(&s, "schedule", Some(due)) {
                let _ = self.inner.ledger.lock().unwrap().connection().execute(
                    "UPDATE schedules_jobs SET problem = ?1 WHERE id = ?2",
                    params![why, s.id.to_string()],
                );
                self.inner.links.news.tell(News {
                    kind: NewsKind::NeedsFixing,
                    title: format!("{} could not start", s.name),
                    body: why,
                    bot_id: Some(s.bot_id.clone()),
                    thread_id: None,
                    key: Some(format!("job:{}", s.id)),
                });
            }
            if let Some(s) = self.get(s.id) {
                self.changed(&s);
            }
        }
        self.send_due(now);
    }

    /// Takes the due ones and sets their next time, counted from now: missed times are one run.
    fn claim(&self, now: DateTime<Utc>) -> Vec<(Schedule, String)> {
        let take = || -> rusqlite::Result<Vec<(Schedule, String)>> {
            let mut guard = self.inner.ledger.lock().unwrap();
            let tx = guard.connection_mut().transaction_with_behavior(TransactionBehavior::Immediate)?;
            let mut taken = Vec::new();
            loop {
                let due = tx
                    .query_row(
                        &format!("SELECT {COLUMNS} FROM schedules_jobs WHERE enabled = 1 AND next_at <= ?1 ORDER BY next_at LIMIT 1"),
                        params![stamp(now)],
                        |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(7)?, read(r)?)),
                    )
                    .optional()?;
                let Some((id, at, schedule)) = due else { break };
                let next = schedule.as_ref().and_then(|s| s.when.next_after(now, zone(&s.time_zone).ok()?)).map(stamp);
                tx.execute(
                    "UPDATE schedules_jobs SET next_at = ?1, enabled = ?2, problem = NULL WHERE id = ?3",
                    params![next, next.is_some(), id],
                )?;
                taken.extend(schedule.map(|s| (s, at)));
            }
            tx.commit()?;
            Ok(taken)
        };
        take().unwrap_or_default()
    }
}
