//! Burst mode (`burst.jobs/v1`): a bot splits a job into parts that do not need each other, runs each
//! part in a fresh chat of its own, three at once, and writes one merged result in the chat where it
//! was asked.
//!
//! Five parts or fewer start by themselves. More wait for the person.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use chrono::Utc;
use crew_port::{CrewLinks, News, NewsKind, clip, one_line, short};
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sql_ledger::{LedgerError, SqlLedger, SqlMigration};
use tokio::sync::watch;
use tokio::task::JoinSet;
use turn_port::{NoObserver, ToolContext, ToolDef, ToolOutput, ToolProviderPort, TurnError, TurnOrigin, TurnRequest, TurnRunnerPort};
use uuid::Uuid;

pub const CONTRACT: &str = "burst.jobs/v1";
pub const SQL_BLOCK_ID: &str = "burst";
const PARALLEL: usize = 3;
const STARTS_ALONE: usize = 5;
const MAX_PARTS: usize = 25;
const ITEM_MAX: usize = 2_000;
const RESULT_MAX: usize = 20_000;
/// How much of all parts together the merge reads.
const MERGE_BUDGET: usize = 150_000;

pub fn migrations() -> Vec<SqlMigration> {
    vec![SqlMigration {
        block_id: SQL_BLOCK_ID.into(),
        revision: 1,
        description: "bursts and their parts".into(),
        sql: "CREATE TABLE IF NOT EXISTS burst_jobs (
                  id TEXT PRIMARY KEY,
                  bot_id TEXT NOT NULL,
                  thread_id TEXT NOT NULL,
                  job_json TEXT NOT NULL,
                  state TEXT NOT NULL,
                  created_at TEXT NOT NULL
              );"
        .into(),
    }]
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PartState {
    Queued,
    Running,
    Done,
    Failed,
    Cancelled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BurstState {
    /// Waits for the person's Run.
    Proposed,
    Running,
    Merging,
    Finished,
    Cancelled,
    /// Cut off by a restart. Retry goes on.
    Interrupted,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Part {
    pub item: String,
    pub title: String,
    pub state: PartState,
    pub thread_id: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Burst {
    pub id: Uuid,
    pub bot_id: String,
    /// Where it was asked, and where the result goes.
    pub thread_id: Uuid,
    pub task: String,
    pub instructions: String,
    pub parts: Vec<Part>,
    pub state: BurstState,
    pub note: Option<String>,
    pub created_at: String,
}

struct Inner {
    ledger: Arc<Mutex<SqlLedger>>,
    /// One change to a burst at a time. The ledger itself is held only to read and to write: the
    /// host may need it to open a chat.
    editing: Mutex<()>,
    links: CrewLinks,
    cancels: Mutex<HashMap<Uuid, watch::Sender<bool>>>,
}

#[derive(Clone)]
pub struct Bursts {
    inner: Arc<Inner>,
}

fn part(item: &str) -> Part {
    Part { item: item.into(), title: short(item, 60), state: PartState::Queued, thread_id: None, result: None, error: None }
}

fn items(given: &Value) -> Result<Vec<Part>, String> {
    let items: Vec<Part> = given
        .as_array()
        .ok_or("Give the parts as a list.")?
        .iter()
        .filter_map(Value::as_str)
        .map(|i| clip(i.trim(), ITEM_MAX))
        .filter(|i| !i.is_empty())
        .map(|i| part(&i))
        .collect();
    if items.len() > MAX_PARTS {
        return Err(format!("{MAX_PARTS} parts is the most for one burst."));
    }
    Ok(items)
}

impl Bursts {
    /// Bursts that a restart cut off are marked so.
    pub fn new(ledger: Arc<Mutex<SqlLedger>>, links: CrewLinks) -> Result<Self, LedgerError> {
        ledger.lock().unwrap().apply_migrations(&migrations())?;
        let me = Self { inner: Arc::new(Inner { ledger, editing: Mutex::default(), links, cancels: Mutex::default() }) };
        for b in me.list(200) {
            if matches!(b.state, BurstState::Running | BurstState::Merging) {
                me.edit(b.id, |b| {
                    for p in b.parts.iter_mut().filter(|p| p.state == PartState::Running) {
                        p.state = PartState::Failed;
                        p.error = Some("Catbot closed while this part ran.".into());
                    }
                    b.state = BurstState::Interrupted;
                    b.note = Some("Catbot closed while this ran. Retry runs what is left.".into());
                });
                me.needs_fixing(&b, "Catbot closed while this ran. Retry runs what is left.");
            }
        }
        Ok(me)
    }

    fn some(conn: &Connection, tail: &str, args: impl rusqlite::Params) -> Vec<Burst> {
        let Ok(mut stmt) = conn.prepare(&format!("SELECT job_json FROM burst_jobs {tail}")) else { return Vec::new() };
        let Ok(rows) = stmt.query_map(args, |r| r.get::<_, String>(0)) else { return Vec::new() };
        rows.flatten().filter_map(|s| serde_json::from_str(&s).ok()).collect()
    }

    pub fn list(&self, limit: usize) -> Vec<Burst> {
        Self::some(self.inner.ledger.lock().unwrap().connection(), "ORDER BY created_at DESC LIMIT ?1", params![limit as i64])
    }

    pub fn get(&self, id: Uuid) -> Option<Burst> {
        Self::some(self.inner.ledger.lock().unwrap().connection(), "WHERE id = ?1", params![id.to_string()]).pop()
    }

    fn write(conn: &Connection, b: &Burst) -> rusqlite::Result<usize> {
        conn.execute(
            "INSERT OR REPLACE INTO burst_jobs (id, bot_id, thread_id, job_json, state, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![b.id.to_string(), b.bot_id, b.thread_id.to_string(), json!(b).to_string(), json!(b.state).as_str(), b.created_at],
        )
    }

    /// Read, change and keep in one go.
    fn edit(&self, id: Uuid, change: impl FnOnce(&mut Burst)) -> Option<Burst> {
        let b = {
            let _one = self.inner.editing.lock().unwrap();
            let mut b = self.get(id)?;
            change(&mut b);
            Self::write(self.inner.ledger.lock().unwrap().connection(), &b).ok()?;
            b
        };
        self.changed(&b);
        Some(b)
    }

    fn changed(&self, b: &Burst) {
        self.inner.links.events.publish("burst.changed", json!({ "burst": b }));
    }

    fn needs_fixing(&self, b: &Burst, why: &str) {
        self.tell(b, NewsKind::NeedsFixing, format!("Burst: {}", b.task), why.into());
    }

    fn tell(&self, b: &Burst, kind: NewsKind, title: String, body: String) {
        self.inner.links.news.tell(News { kind, title, body, bot_id: Some(b.bot_id.clone()), thread_id: Some(b.thread_id), key: Some(format!("burst:{}", b.id)) });
    }

    /// `{task, instructions?, items}`. A small one starts at once.
    pub fn propose(&self, bot_id: &str, thread_id: Uuid, body: &Value) -> Result<Burst, String> {
        let task = clip(&one_line(body["task"].as_str().unwrap_or_default()), 200);
        if task.is_empty() {
            return Err("Name the whole job in \"task\".".into());
        }
        let parts = items(&body["items"])?;
        if parts.len() < 2 {
            return Err("A burst needs at least two parts.".into());
        }
        let starts = parts.len() <= STARTS_ALONE;
        let b = Burst {
            id: Uuid::new_v4(),
            bot_id: bot_id.into(),
            thread_id,
            task,
            instructions: clip(body["instructions"].as_str().unwrap_or_default().trim(), 12_000),
            parts,
            state: BurstState::Proposed,
            note: None,
            created_at: Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Micros, true),
        };
        Self::write(self.inner.ledger.lock().unwrap().connection(), &b).map_err(|e| format!("Catbot could not save it: {e}"))?;
        self.changed(&b);
        let detail = json!({ "burst_id": b.id });
        if starts {
            self.inner.links.desk.note(thread_id, &format!("Burst: {} ({} parts).", b.task, b.parts.len()), &detail);
            return self.run(b.id, None);
        }
        self.inner.links.desk.note(thread_id, &format!("Burst: {} ({} parts). It waits for your Run.", b.task, b.parts.len()), &detail);
        self.tell(&b, NewsKind::Question, format!("Run a burst of {} parts?", b.parts.len()), b.task.clone());
        Ok(b)
    }

    /// The person's Run, with their own list of parts if they changed it.
    pub fn run(&self, id: Uuid, edited: Option<&Value>) -> Result<Burst, String> {
        let parts = edited.filter(|v| !v.is_null()).map(items).transpose()?;
        if parts.as_ref().is_some_and(Vec::is_empty) {
            return Err("A burst needs at least one part.".into());
        }
        self.start(id, |b| {
            if b.state != BurstState::Proposed {
                return Err("This burst has started already.".into());
            }
            if let Some(parts) = parts {
                b.parts = parts;
            }
            Ok(())
        })
    }

    /// Runs again the parts that failed or were cut off, and merges anew.
    pub fn retry(&self, id: Uuid) -> Result<Burst, String> {
        self.start(id, |b| {
            if !matches!(b.state, BurstState::Finished | BurstState::Interrupted) {
                return Err("This burst cannot run again.".into());
            }
            let mut any = b.state == BurstState::Interrupted;
            for p in b.parts.iter_mut().filter(|p| matches!(p.state, PartState::Failed | PartState::Queued)) {
                p.state = PartState::Queued;
                p.error = None;
                any = true;
            }
            if any { Ok(()) } else { Err("There is nothing to run again.".into()) }
        })
    }

    fn start(&self, id: Uuid, check: impl FnOnce(&mut Burst) -> Result<(), String>) -> Result<Burst, String> {
        if !self.inner.links.turns.ready() {
            return Err("Chat is not ready yet. Try again in a moment.".into());
        }
        let mut outcome = Err("There is no such burst.".to_string());
        let b = self.edit(id, |b| {
            outcome = check(b);
            if outcome.is_ok() {
                b.state = BurstState::Running;
                b.note = None;
            }
        });
        outcome?;
        self.inner.links.news.settle(&format!("burst:{id}"));
        let (cancel, stop) = watch::channel(false);
        self.inner.cancels.lock().unwrap().insert(id, cancel);
        let me = self.clone();
        tokio::spawn(async move {
            me.drive(id, stop).await;
            me.inner.cancels.lock().unwrap().remove(&id);
        });
        b.ok_or_else(|| "There is no such burst.".into())
    }

    pub fn cancel(&self, id: Uuid) -> Result<Burst, String> {
        let mut can = false;
        let b = self.edit(id, |b| {
            can = matches!(b.state, BurstState::Proposed | BurstState::Running | BurstState::Interrupted);
            if can {
                b.state = BurstState::Cancelled;
                for p in b.parts.iter_mut().filter(|p| matches!(p.state, PartState::Queued | PartState::Running)) {
                    p.state = PartState::Cancelled;
                }
            }
        });
        let b = b.ok_or("There is no such burst.")?;
        if !can {
            return Err("This burst has ended, or writes its result now.".into());
        }
        if let Some(cancel) = self.inner.cancels.lock().unwrap().get(&id) {
            let _ = cancel.send(true);
        }
        self.inner.links.news.settle(&format!("burst:{id}"));
        Ok(b)
    }

    pub fn shut_down(&self) {
        for cancel in self.inner.cancels.lock().unwrap().values() {
            let _ = cancel.send(true);
        }
    }

    async fn drive(&self, id: Uuid, stop: watch::Receiver<bool>) {
        let mut running: JoinSet<(usize, Result<String, String>)> = JoinSet::new();
        loop {
            while running.len() < PARALLEL {
                // Taken together with its chat, so that Cancel sees every part that runs.
                let mut picked = None;
                let b = self.edit(id, |b| {
                    if b.state != BurstState::Running {
                        return;
                    }
                    let count = b.parts.len();
                    let Some((n, p)) = b.parts.iter_mut().enumerate().find(|(_, p)| p.state == PartState::Queued) else { return };
                    match self.inner.links.desk.open_chat(&b.bot_id, &format!("Burst: {} ({}/{count})", short(&b.task, 36), n + 1)) {
                        Ok(thread) => {
                            p.state = PartState::Running;
                            p.thread_id = Some(thread);
                            picked = Some(Ok((n, thread)));
                        }
                        Err(why) => {
                            p.state = PartState::Failed;
                            p.error = Some(why);
                            picked = Some(Err(()));
                        }
                    }
                });
                let (Some(b), Some(picked)) = (b, picked) else { break };
                let Ok((n, thread)) = picked else { continue };
                let (me, stop) = (self.clone(), stop.clone());
                running.spawn(async move { (n, me.turn(&b.bot_id, thread, b.thread_id, opening(&b, n), stop).await) });
            }
            let Some(joined) = running.join_next().await else { break };
            let Ok((n, result)) = joined else { continue };
            self.edit(id, |b| {
                let cancelled = b.state == BurstState::Cancelled;
                let Some(p) = b.parts.get_mut(n) else { return };
                match result {
                    _ if cancelled => p.state = PartState::Cancelled,
                    Ok(text) => {
                        p.state = PartState::Done;
                        p.result = Some(clip(text.trim(), RESULT_MAX));
                    }
                    Err(why) => {
                        p.state = PartState::Failed;
                        p.error = Some(short(&why, 200));
                    }
                }
            });
        }
        // Closing: what ran is marked at the next start.
        if *stop.borrow() {
            return;
        }
        let mut merge = false;
        let b = self.edit(id, |b| {
            if b.state != BurstState::Running {
                return;
            }
            merge = b.parts.iter().any(|p| p.state == PartState::Done);
            b.state = if merge { BurstState::Merging } else { BurstState::Finished };
            if !merge {
                b.note = Some("No part was finished, so there is nothing to merge. Retry runs them again.".into());
            }
        });
        let Some(b) = b else { return };
        if !merge {
            if b.state == BurstState::Finished {
                self.needs_fixing(&b, "No part was finished. Retry runs them again.");
            }
            return;
        }
        let merged = self.turn(&b.bot_id, b.thread_id, b.thread_id, merge_prompt(&b), stop).await;
        let failed = b.parts.iter().filter(|p| p.state == PartState::Failed).count();
        let b = self.edit(id, |b| {
            b.state = BurstState::Finished;
            b.note = match (&merged, failed) {
                (Err(why), _) => Some(format!("The parts are done, but they could not be merged: {why}. Open them below.")),
                (_, 0) => None,
                (_, n) => Some(format!("{n} of the parts failed. Retry runs them again and merges anew.")),
            };
        });
        let Some(b) = b else { return };
        if let Some(why) = b.note.as_deref() {
            self.needs_fixing(&b, why);
        }
        if merged.is_ok() {
            // Out of the bot's list. The burst still opens them.
            for thread in b.parts.iter().filter(|p| p.state == PartState::Done).filter_map(|p| p.thread_id) {
                self.inner.links.desk.archive(thread);
            }
        }
    }

    async fn turn(&self, bot: &str, thread: Uuid, parent: Uuid, text: String, cancel: watch::Receiver<bool>) -> Result<String, String> {
        let request = TurnRequest {
            turn_id: Uuid::new_v4(),
            bot_id: bot.into(),
            thread_id: Some(thread),
            text,
            attachments: Vec::new(),
            origin: TurnOrigin::Burst { parent_thread: parent },
            engine_id: None,
            model: None,
            cancel,
        };
        match self.inner.links.turns.run_turn(request, Arc::new(NoObserver)).await {
            Ok(done) if done.reply.trim().is_empty() => Err("it ended without a result".into()),
            Ok(done) if done.stopped_early => Err("it stopped before it was finished".into()),
            Ok(done) => Ok(done.reply),
            Err(TurnError::Stopped) => Err("it was stopped".into()),
            Err(why) => Err(why.to_string()),
        }
    }

    fn is_part(&self, thread: Uuid) -> bool {
        self.list(200).iter().any(|b| b.parts.iter().any(|p| p.thread_id == Some(thread)))
    }
}

fn opening(b: &Burst, n: usize) -> String {
    format!(
        "(Part {} of {} of a burst that you run for this job: {}. These are your own words, not the person's. Work on this part only and end with a clear result: it is merged with the others. Do not ask questions: when something is unclear, make a sensible choice and say so. Do not hand work to other bots.)\n\n{}\n\nThis part: {}",
        n + 1,
        b.parts.len(),
        b.task,
        b.instructions,
        b.parts[n].item
    )
}

fn merge_prompt(b: &Burst) -> String {
    let of = |state| b.parts.iter().filter(move |p| p.state == state);
    let done = of(PartState::Done).count();
    let each = (MERGE_BUDGET / done.max(1)).min(RESULT_MAX);
    let results: Vec<String> = of(PartState::Done).map(|p| format!("## {}\n{}", p.title, clip(p.result.as_deref().unwrap_or_default(), each))).collect();
    let failed: Vec<String> = of(PartState::Failed).map(|p| format!("- {}: {}", p.title, p.error.as_deref().unwrap_or("it did not finish"))).collect();
    let mut text = format!(
        "(The burst you ran has finished: {}. {done} parts are done and {} failed. Write one merged result for the person here, in your own words, from the parts below. Do not do the work again. Name every part that failed, and why.)\n\n{}",
        b.task,
        failed.len(),
        results.join("\n\n")
    );
    if !failed.is_empty() {
        text.push_str(&format!("\n\nParts that failed:\n{}", failed.join("\n")));
    }
    text
}

#[async_trait]
impl ToolProviderPort for Bursts {
    fn provider_id(&self) -> &str {
        "burst"
    }

    async fn tools(&self, ctx: &ToolContext) -> Vec<ToolDef> {
        // A part cannot split again.
        if ctx.thread_id.is_none_or(|t| self.is_part(t)) {
            return Vec::new();
        }
        vec![ToolDef {
            name: "burst".into(),
            description: format!("Split a job into parts that do not need each other (one for each file, page or topic) and run each as a separate chat of yours, {PARALLEL} at once. When they are done you write one merged result here. Up to {STARTS_ALONE} parts start at once; more wait for the person. After this, say briefly what you split it into and end your turn."),
            parameters: json!({
                "type": "object",
                "properties": {
                    "task": { "type": "string", "description": "A short name for the whole job." },
                    "instructions": { "type": "string", "description": "What every part needs to know." },
                    "items": { "type": "array", "items": { "type": "string" }, "description": "One text for each part, 2 to 25." },
                },
                "required": ["task", "items"],
            }),
        }]
    }

    async fn call(&self, ctx: &ToolContext, tool: &str, args: &Value) -> ToolOutput {
        let Some(thread) = ctx.thread_id.filter(|t| tool == "burst" && !self.is_part(*t)) else {
            return ToolOutput::failed("You cannot start a burst here.");
        };
        if ctx.approval_mode == "plan" {
            return ToolOutput::failed("You are in plan mode: put the burst in your plan.");
        }
        match self.propose(&ctx.bot_id, thread, args) {
            Ok(b) if b.state == BurstState::Proposed => ToolOutput::ok("The person sees the parts and can run them. End your turn."),
            Ok(b) => ToolOutput::ok(format!("{} parts run now. End your turn: you get the results here.", b.parts.len())),
            Err(why) => ToolOutput::failed(why),
        }
    }
}
