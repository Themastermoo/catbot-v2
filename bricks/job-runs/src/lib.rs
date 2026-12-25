//! Runs saved jobs (`job.run/v1`): a schedule, a trigger, the daily brief.
//!
//! Each job keeps one chat of its own, so its bot sees what it did last time. One run of a job works
//! at a time and one more may wait for it; a third is skipped. How a run ended is news for the
//! person.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{SecondsFormat, Utc};
use crew_port::{CrewLinks, JobRun, JobRunPort, JobStart, JobState, News, NewsKind, clip, short};
use rusqlite::{OptionalExtension, Row, params};
use serde_json::json;
use sql_ledger::{LedgerError, SqlLedger, SqlMigration};
use tokio::sync::watch;
use turn_port::{NoObserver, TurnError, TurnRequest, TurnRunnerPort};
use uuid::Uuid;

pub const SQL_BLOCK_ID: &str = "job_runs";
const RUNS_KEPT: i64 = 500;
/// How long a run waits for the one before it.
const WAIT_MOST: Duration = Duration::from_secs(2 * 60 * 60);

pub fn migrations() -> Vec<SqlMigration> {
    vec![SqlMigration {
        block_id: SQL_BLOCK_ID.into(),
        revision: 1,
        description: "chats and runs of saved jobs".into(),
        sql: "CREATE TABLE IF NOT EXISTS job_runs_chats (
                  job_id TEXT PRIMARY KEY,
                  kind TEXT NOT NULL,
                  thread_id TEXT NOT NULL
              );
              CREATE TABLE IF NOT EXISTS job_runs_log (
                  run_id TEXT PRIMARY KEY,
                  job_id TEXT NOT NULL,
                  name TEXT NOT NULL,
                  bot_id TEXT NOT NULL,
                  state TEXT NOT NULL,
                  source TEXT NOT NULL,
                  scheduled_for TEXT,
                  started_at TEXT NOT NULL,
                  finished_at TEXT,
                  thread_id TEXT,
                  output TEXT,
                  error TEXT
              );
              CREATE INDEX IF NOT EXISTS idx_job_runs_log_job ON job_runs_log(job_id, started_at);"
            .into(),
    }]
}

struct Active {
    run_id: Uuid,
    job_id: Uuid,
    cancel: watch::Sender<bool>,
}

struct Inner {
    ledger: Arc<Mutex<SqlLedger>>,
    links: CrewLinks,
    active: Mutex<Vec<Active>>,
    /// One run of a job at a time.
    turns: Mutex<HashMap<Uuid, Arc<tokio::sync::Mutex<()>>>>,
    /// Catbot closes: what ends now was cut off, and the next start says so.
    closing: AtomicBool,
}

#[derive(Clone)]
pub struct JobRuns {
    inner: Arc<Inner>,
}

fn now() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Micros, true)
}

fn word(state: JobState) -> String {
    json!(state).as_str().unwrap_or_default().to_string()
}

fn read(row: &Row<'_>) -> rusqlite::Result<JobRun> {
    let id = |at: usize| -> rusqlite::Result<Option<Uuid>> {
        Ok(row.get::<_, Option<String>>(at)?.and_then(|s| Uuid::parse_str(&s).ok()))
    };
    Ok(JobRun {
        run_id: id(0)?.unwrap_or_default(),
        job_id: id(1)?.unwrap_or_default(),
        state: serde_json::from_value(json!(row.get::<_, String>(2)?)).unwrap_or(JobState::Failed),
        source: row.get(3)?,
        scheduled_for: row.get(4)?,
        started_at: row.get(5)?,
        finished_at: row.get(6)?,
        thread_id: id(7)?,
        output: row.get(8)?,
        error: row.get(9)?,
    })
}

impl JobRuns {
    /// Runs that were cut off by a restart are marked so.
    pub fn new(ledger: Arc<Mutex<SqlLedger>>, links: CrewLinks) -> Result<Self, LedgerError> {
        {
            let mut guard = ledger.lock().unwrap();
            guard.apply_migrations(&migrations())?;
            guard.connection().execute(
                "UPDATE job_runs_log SET state = 'failed', finished_at = ?1, error = 'Catbot closed while this ran.'
                 WHERE state IN ('working', 'waiting')",
                params![now()],
            )?;
        }
        Ok(Self { inner: Arc::new(Inner { ledger, links, active: Mutex::default(), turns: Mutex::default(), closing: AtomicBool::new(false) }) })
    }

    pub fn shut_down(&self) {
        self.inner.closing.store(true, Ordering::SeqCst);
        for run in self.inner.active.lock().unwrap().iter() {
            let _ = run.cancel.send(true);
        }
    }

    async fn go(&self, job: JobStart, mut run: JobRun, cancel: watch::Receiver<bool>) {
        let inner = &self.inner;
        let one = inner.turns.lock().unwrap().entry(job.job_id).or_default().clone();
        let mut stop = cancel.clone();
        let place = tokio::select! {
            place = one.lock() => Some(place),
            _ = stop.wait_for(|s| *s) => None,
            _ = tokio::time::sleep(WAIT_MOST) => None,
        };
        if place.is_none() || *cancel.borrow() {
            run.state = if *cancel.borrow() { JobState::Stopped } else { JobState::Skipped };
            run.error = Some(if *cancel.borrow() { "It was stopped." } else { "Its last run was still at work two hours later." }.into());
            return self.finish(&job, run);
        }
        run.state = JobState::Working;
        run.started_at = now();
        self.keep(&job, &run);
        let request = TurnRequest {
            turn_id: run.run_id,
            bot_id: job.bot_id.clone(),
            thread_id: run.thread_id,
            text: job.text.clone(),
            attachments: Vec::new(),
            origin: job.origin.clone(),
            engine_id: None,
            model: None,
            cancel,
        };
        match inner.links.turns.run_turn(request, Arc::new(NoObserver)).await {
            Ok(done) if done.reply.trim().is_empty() => {
                run.state = JobState::Failed;
                run.error = Some("It ended without a reply. Its chat shows why.".into());
            }
            Ok(done) => {
                run.state = if done.stopped_early { JobState::Stopped } else { JobState::Done };
                run.output = Some(clip(done.reply.trim(), 1000));
                if done.stopped_early {
                    run.error = Some("It stopped before it was finished.".into());
                }
            }
            Err(TurnError::Stopped) => {
                run.state = JobState::Stopped;
                run.error = Some("It was stopped.".into());
            }
            Err(why) => {
                run.state = JobState::Failed;
                run.error = Some(short(&why.to_string(), 300));
            }
        }
        self.finish(&job, run);
    }

    fn finish(&self, job: &JobStart, mut run: JobRun) {
        if self.inner.closing.load(Ordering::SeqCst) {
            return;
        }
        run.finished_at = Some(now());
        self.inner.active.lock().unwrap().retain(|a| a.run_id != run.run_id);
        self.keep(job, &run);
        let key = format!("job:{}", job.job_id);
        let news = |kind, title: String, body: String| News {
            kind,
            title,
            body,
            bot_id: Some(job.bot_id.clone()),
            thread_id: run.thread_id,
            key: Some(key.clone()),
        };
        match run.state {
            // The Chief writes in its own chat, where the person sees it.
            JobState::Done if job.kind == "chief" => self.inner.links.news.settle(&key),
            JobState::Done => self.inner.links.news.tell(news(NewsKind::News, job.name.clone(), run.output.clone().unwrap_or_default())),
            JobState::Failed => {
                let why = run.error.clone().unwrap_or_default();
                self.inner.links.news.tell(news(NewsKind::NeedsFixing, format!("{} failed", job.name), why));
            }
            _ => {}
        }
    }

    fn keep(&self, job: &JobStart, run: &JobRun) {
        {
            let guard = self.inner.ledger.lock().unwrap();
            let conn = guard.connection();
            let _ = conn.execute(
                "INSERT OR REPLACE INTO job_runs_log
                     (run_id, job_id, state, source, scheduled_for, started_at, finished_at, thread_id, output, error, name, bot_id)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
                params![
                    run.run_id.to_string(),
                    run.job_id.to_string(),
                    word(run.state),
                    run.source,
                    run.scheduled_for,
                    run.started_at,
                    run.finished_at,
                    run.thread_id.map(|t| t.to_string()),
                    run.output,
                    run.error,
                    job.name,
                    job.bot_id,
                ],
            );
            let _ = conn.execute(
                "DELETE FROM job_runs_log WHERE run_id NOT IN (SELECT run_id FROM job_runs_log ORDER BY started_at DESC LIMIT ?1)",
                params![RUNS_KEPT],
            );
        }
        self.inner.links.events.publish("job.changed", json!({ "kind": job.kind, "job_id": job.job_id, "run": run }));
    }
}

impl JobRunPort for JobRuns {
    fn start(&self, job: JobStart) -> Result<JobRun, String> {
        let inner = &self.inner;
        if !inner.links.turns.ready() {
            return Err("Chat is not ready yet. Try again in a moment.".into());
        }
        let bot = inner.links.crew.bot(&job.bot_id).ok_or("Its bot is gone. Choose another bot for it.")?;
        if bot.archived {
            return Err(format!("{} is archived. Choose another bot for it.", bot.name));
        }
        let known = job.thread_id.or_else(|| self.chat_of(job.job_id)).filter(|t| inner.links.desk.exists(*t));
        let thread = match known {
            Some(thread) => thread,
            None => {
                let thread = inner.links.desk.open_chat(&bot.id, &job.name)?;
                let guard = inner.ledger.lock().unwrap();
                guard
                    .connection()
                    .execute(
                        "INSERT OR REPLACE INTO job_runs_chats (job_id, kind, thread_id) VALUES (?1, ?2, ?3)",
                        params![job.job_id.to_string(), job.kind, thread.to_string()],
                    )
                    .map_err(|e| e.to_string())?;
                thread
            }
        };
        let mut run = JobRun {
            run_id: Uuid::new_v4(),
            job_id: job.job_id,
            state: JobState::Working,
            source: job.source.clone(),
            scheduled_for: job.scheduled_for.clone(),
            started_at: now(),
            finished_at: None,
            thread_id: Some(thread),
            output: None,
            error: None,
        };
        let (cancel, stop) = watch::channel(false);
        {
            let mut active = inner.active.lock().unwrap();
            let mine: Vec<&Active> = active.iter().filter(|a| a.job_id == job.job_id).collect();
            if mine.len() > 1 {
                run.state = JobState::Skipped;
                run.finished_at = Some(now());
                run.error = Some("A run already waited for the last one to end.".into());
            } else {
                if !mine.is_empty() {
                    run.state = JobState::Waiting;
                }
                active.push(Active { run_id: run.run_id, job_id: job.job_id, cancel });
            }
        }
        self.keep(&job, &run);
        if run.state != JobState::Skipped {
            let me = self.clone();
            let mine = run.clone();
            tokio::spawn(async move { me.go(job, mine, stop).await });
        }
        Ok(run)
    }

    fn runs(&self, job_id: Uuid, limit: usize) -> Vec<JobRun> {
        let guard = self.inner.ledger.lock().unwrap();
        let Ok(mut stmt) = guard.connection().prepare(
            "SELECT run_id, job_id, state, source, scheduled_for, started_at, finished_at, thread_id, output, error
             FROM job_runs_log WHERE job_id = ?1 ORDER BY started_at DESC LIMIT ?2",
        ) else {
            return Vec::new();
        };
        let Ok(rows) = stmt.query_map(params![job_id.to_string(), limit as i64], read) else { return Vec::new() };
        rows.flatten().collect()
    }

    fn stop(&self, job_id: Uuid) -> bool {
        let active = self.inner.active.lock().unwrap();
        let mut any = false;
        for run in active.iter().filter(|a| a.job_id == job_id) {
            any |= run.cancel.send(true).is_ok();
        }
        any
    }

    fn owns_chat(&self, kind: &str, thread_id: Uuid) -> bool {
        let guard = self.inner.ledger.lock().unwrap();
        guard
            .connection()
            .query_row(
                "SELECT 1 FROM job_runs_chats WHERE kind = ?1 AND thread_id = ?2",
                params![kind, thread_id.to_string()],
                |_| Ok(()),
            )
            .is_ok()
    }

    fn chat_of(&self, job_id: Uuid) -> Option<Uuid> {
        let guard = self.inner.ledger.lock().unwrap();
        guard
            .connection()
            .query_row("SELECT thread_id FROM job_runs_chats WHERE job_id = ?1", params![job_id.to_string()], |r| r.get::<_, String>(0))
            .optional()
            .ok()
            .flatten()
            .and_then(|s| Uuid::parse_str(&s).ok())
    }

    fn active(&self, job_id: Uuid) -> bool {
        self.inner.active.lock().unwrap().iter().any(|a| a.job_id == job_id)
    }

    fn forget(&self, job_id: Uuid) {
        self.stop(job_id);
        {
            let guard = self.inner.ledger.lock().unwrap();
            for table in ["job_runs_chats", "job_runs_log"] {
                let _ = guard.connection().execute(&format!("DELETE FROM {table} WHERE job_id = ?1"), params![job_id.to_string()]);
            }
        }
        self.inner.links.news.settle(&format!("job:{job_id}"));
    }
}
