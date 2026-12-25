//! The task board (`board.tasks/v1`): work for the person and the bots.
//!
//! A task given to a bot starts by itself when that bot is free, one at a time for each bot, in a
//! chat of its own. A task can wait for others, and is told what they came to. The bot's reply
//! settles it, or `task_update` does. A bot that asks something waits for the person's answer in the
//! task's chat.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use chrono::{SecondsFormat, Utc};
use crew_port::{CrewLinks, News, NewsKind, clip, one_line, short};
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sql_ledger::{LedgerError, SqlLedger, SqlMigration};
use tokio::sync::watch;
use turn_port::{NoObserver, TurnError, TurnOrigin, TurnRequest, TurnRunnerPort};
use uuid::Uuid;

mod tools;

pub const CONTRACT: &str = "board.tasks/v1";
pub const SQL_BLOCK_ID: &str = "task_board";
/// Turns without an answer before a task fails.
const TRIES: u32 = 3;
const TITLE_MAX: usize = 120;
const NOTES_MAX: usize = 8000;
const RESULT_MAX: usize = 4000;

pub fn migrations() -> Vec<SqlMigration> {
    vec![SqlMigration {
        block_id: SQL_BLOCK_ID.into(),
        revision: 1,
        description: "tasks for the person and the bots".into(),
        sql: "CREATE TABLE IF NOT EXISTS task_board_tasks (
                  id TEXT PRIMARY KEY,
                  state TEXT NOT NULL,
                  thread_id TEXT,
                  task_json TEXT NOT NULL,
                  created_at TEXT NOT NULL
              );"
        .into(),
    }]
}

/// The three columns of the board.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Todo,
    Doing,
    Done,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    /// For the tasks in `after`.
    Waiting,
    /// Starts when its bot is free. Without a bot it is the person's own.
    Ready,
    Working,
    /// Its bot asked the person something.
    Asking,
    Paused,
    Done,
    Failed,
    Cancelled,
}

impl State {
    pub fn status(self) -> Status {
        match self {
            Self::Working | Self::Asking => Status::Doing,
            Self::Done | Self::Cancelled => Status::Done,
            _ => Status::Todo,
        }
    }
    fn ended(self) -> bool {
        matches!(self, Self::Done | Self::Failed | Self::Cancelled)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Task {
    pub id: Uuid,
    pub title: String,
    pub notes: String,
    pub status: Status,
    pub state: State,
    pub bot_id: Option<String>,
    pub project_id: Option<String>,
    /// Tasks that have to be done first.
    #[serde(default)]
    pub after: Vec<Uuid>,
    pub thread_id: Option<Uuid>,
    /// What it came to, or its bot's question.
    pub result: Option<String>,
    #[serde(default)]
    pub tries: u32,
    /// "person", or the bot that added it.
    pub by: String,
    /// How many tasks led to this one: a task that a task's bot added is one deeper.
    #[serde(default)]
    pub depth: u32,
    pub created_at: String,
    pub finished_at: Option<String>,
}

/// How a bot settled its task.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Settled {
    Done(String),
    Failed(String),
    Ask(String),
}

struct Inner {
    ledger: Arc<Mutex<SqlLedger>>,
    /// One change to the board at a time. The ledger itself is held only to read and to write:
    /// the host may need it to answer who the bots are.
    editing: Mutex<()>,
    links: CrewLinks,
    /// Turns that the board started, by task.
    live: Mutex<HashMap<Uuid, (Uuid, watch::Sender<bool>)>>,
    /// What `task_update` said in a chat, until its turn ends.
    settled: Mutex<HashMap<Uuid, Settled>>,
    /// Catbot closes: what ends now was cut off, and the next start tries it again.
    closing: AtomicBool,
}

#[derive(Clone)]
pub struct TaskBoard {
    inner: Arc<Inner>,
}

fn now() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Micros, true)
}

fn read_all(conn: &Connection) -> Vec<Task> {
    let Ok(mut stmt) = conn.prepare("SELECT task_json FROM task_board_tasks ORDER BY created_at") else { return Vec::new() };
    let Ok(rows) = stmt.query_map([], |r| r.get::<_, String>(0)) else { return Vec::new() };
    rows.flatten().filter_map(|s| serde_json::from_str(&s).ok()).collect()
}

/// Whether `id` waiting for `after` closes a circle.
fn circle(tasks: &[Task], id: Uuid, after: &[Uuid]) -> bool {
    let mut seen = Vec::new();
    let mut open = after.to_vec();
    while let Some(next) = open.pop() {
        if next == id {
            return true;
        }
        if !seen.contains(&next) {
            seen.push(next);
            open.extend(tasks.iter().filter(|t| t.id == next).flat_map(|t| t.after.clone()));
        }
    }
    false
}

/// A task waits until those before it are done. One before it that failed or was cancelled keeps it
/// waiting: the person decides.
fn settle_waiting(tasks: &mut [Task]) {
    let known: HashMap<Uuid, State> = tasks.iter().map(|t| (t.id, t.state)).collect();
    for t in tasks.iter_mut() {
        let blocked = t.after.iter().any(|a| known.get(a).is_some_and(|s| *s != State::Done));
        match t.state {
            State::Waiting if !blocked => t.state = State::Ready,
            State::Ready if blocked => t.state = State::Waiting,
            _ => {}
        }
    }
}

impl TaskBoard {
    /// Work that a restart cut off goes back to its bot's queue, and counts as one try.
    pub fn new(ledger: Arc<Mutex<SqlLedger>>, links: CrewLinks) -> Result<Self, LedgerError> {
        ledger.lock().unwrap().apply_migrations(&migrations())?;
        let me = Self { inner: Arc::new(Inner { ledger, editing: Mutex::default(), links, live: Mutex::default(), settled: Mutex::default(), closing: AtomicBool::new(false) }) };
        let _ = me.change(|tasks| {
            for t in tasks.iter_mut().filter(|t| t.state == State::Working) {
                t.tries += 1;
                t.state = if t.tries >= TRIES { State::Failed } else { State::Ready };
                t.result = Some("Catbot closed while this was worked on.".into());
            }
            Ok(())
        });
        Ok(me)
    }

    pub fn list(&self) -> Vec<Task> {
        read_all(self.inner.ledger.lock().unwrap().connection())
    }

    pub fn get(&self, id: Uuid) -> Option<Task> {
        self.list().into_iter().find(|t| t.id == id)
    }

    /// Read, change and keep the whole board in one go, then tell the pages what changed.
    fn change<T>(&self, f: impl FnOnce(&mut Vec<Task>) -> Result<T, String>) -> Result<T, String> {
        let (out, changed, gone) = {
            let _one = self.inner.editing.lock().unwrap();
            let before = self.list();
            let mut tasks = before.clone();
            let out = f(&mut tasks)?;
            settle_waiting(&mut tasks);
            for t in &mut tasks {
                t.status = t.state.status();
            }
            let changed: Vec<Task> = tasks.iter().filter(|t| !before.contains(t)).cloned().collect();
            let gone: Vec<Uuid> = before.iter().map(|t| t.id).filter(|id| !tasks.iter().any(|t| t.id == *id)).collect();
            let write = || -> rusqlite::Result<()> {
                let mut guard = self.inner.ledger.lock().unwrap();
                let tx = guard.connection_mut().transaction()?;
                for t in &changed {
                    tx.execute(
                        "INSERT OR REPLACE INTO task_board_tasks (id, state, thread_id, task_json, created_at) VALUES (?1, ?2, ?3, ?4, ?5)",
                        params![t.id.to_string(), json!(t.state).as_str(), t.thread_id.map(|x| x.to_string()), json!(t).to_string(), t.created_at],
                    )?;
                }
                for id in &gone {
                    tx.execute("DELETE FROM task_board_tasks WHERE id = ?1", params![id.to_string()])?;
                }
                tx.commit()
            };
            write().map_err(|e| format!("Catbot could not save it: {e}"))?;
            (out, changed, gone)
        };
        for t in changed {
            self.inner.links.events.publish("task.changed", json!({ "task": t }));
        }
        for id in gone {
            self.inner.links.events.publish("task.changed", json!({ "deleted": id }));
        }
        Ok(out)
    }

    fn after(&self, tasks: &[Task], id: Uuid, given: &Value) -> Result<Vec<Uuid>, String> {
        let mut after = Vec::new();
        for one in given.as_array().into_iter().flatten().filter_map(Value::as_str) {
            // Bots name a task by its title.
            let found = tasks.iter().rev().find(|t| Uuid::parse_str(one).is_ok_and(|u| u == t.id) || t.title.eq_ignore_ascii_case(one.trim()));
            let found = found.ok_or_else(|| format!("There is no task \"{one}\" to wait for."))?;
            if !after.contains(&found.id) {
                after.push(found.id);
            }
        }
        if circle(tasks, id, &after) {
            return Err("Then the tasks would wait for each other.".into());
        }
        Ok(after)
    }

    fn fill(&self, t: &mut Task, body: &Value) -> Result<(), String> {
        if let Some(title) = body["title"].as_str() {
            t.title = one_line(title);
        }
        if let Some(notes) = body["notes"].as_str() {
            t.notes = notes.trim().into();
        }
        if t.title.is_empty() || t.title.chars().count() > TITLE_MAX {
            return Err(format!("Give the task a title of 1 to {TITLE_MAX} characters."));
        }
        if t.notes.chars().count() > NOTES_MAX {
            return Err(format!("Notes are at most {NOTES_MAX} characters."));
        }
        if let Some(project) = body.get("project_id") {
            t.project_id = project.as_str().map(str::to_string);
        }
        if let Some(bot) = body.get("bot_id") {
            let bot = bot.as_str().map(str::trim).filter(|b| !b.is_empty()).map(str::to_string);
            if bot != t.bot_id {
                if t.state == State::Working {
                    return Err("Pause it before you give it to another bot.".into());
                }
                if let Some(id) = &bot
                    && self.inner.links.crew.bot(id).is_none_or(|b| b.archived)
                {
                    return Err("Give it to one of your bots.".into());
                }
                // Another bot starts afresh.
                t.thread_id = None;
                t.bot_id = bot;
            }
        }
        Ok(())
    }

    /// `{title, notes?, bot_id?, project_id?, after?, status?}`. A task with a bot starts by itself;
    /// `paused: true` holds it.
    pub fn add(&self, body: &Value, by: &str, depth: u32) -> Result<Task, String> {
        let t = self.change(|tasks| {
            let mut t = Task {
                id: Uuid::new_v4(),
                title: String::new(),
                notes: String::new(),
                status: Status::Todo,
                state: State::Ready,
                bot_id: None,
                project_id: None,
                after: Vec::new(),
                thread_id: None,
                result: None,
                tries: 0,
                by: by.into(),
                depth,
                created_at: now(),
                finished_at: None,
            };
            self.fill(&mut t, body)?;
            t.after = self.after(tasks, t.id, &body["after"])?;
            match body["status"].as_str() {
                Some("done") => t.state = State::Done,
                _ if body["paused"] == true => t.state = State::Paused,
                Some("doing") if t.bot_id.is_none() => t.state = State::Working,
                _ => {}
            }
            tasks.push(t.clone());
            Ok(t)
        })?;
        self.tick();
        Ok(self.get(t.id).unwrap_or(t))
    }

    /// Any of what `add` takes. `status`: "todo" starts it again, "doing" starts it or lets it go on,
    /// "done" settles it by hand. `state`: "paused" or "cancelled".
    pub fn update(&self, id: Uuid, body: &Value) -> Result<Task, String> {
        let mut stop = false;
        self.change(|tasks| {
            let all = tasks.clone();
            let t = tasks.iter_mut().find(|t| t.id == id).ok_or("There is no such task.")?;
            self.fill(t, body)?;
            if body.get("after").is_some() {
                t.after = self.after(&all, id, &body["after"])?;
            }
            let was = t.state;
            let wanted = match (body["state"].as_str(), body["status"].as_str()) {
                (Some("paused"), _) => Some(State::Paused),
                (Some("cancelled"), _) => Some(State::Cancelled),
                (Some("ready"), _) | (None, Some("todo")) => Some(State::Ready),
                (None, Some("doing")) if t.bot_id.is_none() => Some(State::Working),
                (None, Some("doing")) if matches!(was, State::Working | State::Asking) => None,
                (None, Some("doing")) => Some(State::Ready),
                (None, Some("done")) => Some(State::Done),
                (None, None) => None,
                _ => return Err("A task is todo, doing or done.".into()),
            };
            if let Some(state) = wanted.filter(|s| *s != was) {
                stop = was == State::Working;
                t.state = state;
                t.finished_at = state.ended().then(now);
                if state == State::Ready {
                    t.tries = 0;
                }
            }
            Ok(())
        })?;
        if stop {
            self.stop_turn(id);
        }
        self.inner.links.news.settle(&format!("task:{id}"));
        self.tick();
        self.get(id).ok_or_else(|| "There is no such task.".into())
    }

    /// Its chat stays.
    pub fn delete(&self, id: Uuid) -> Result<(), String> {
        self.change(|tasks| {
            let at = tasks.iter().position(|t| t.id == id).ok_or("There is no such task.")?;
            tasks.remove(at);
            for t in tasks.iter_mut() {
                t.after.retain(|a| *a != id);
            }
            Ok(())
        })?;
        self.stop_turn(id);
        self.inner.links.news.settle(&format!("task:{id}"));
        self.tick();
        Ok(())
    }

    fn stop_turn(&self, id: Uuid) {
        if let Some((_, cancel)) = self.inner.live.lock().unwrap().get(&id) {
            let _ = cancel.send(true);
        }
    }

    pub fn shut_down(&self) {
        self.inner.closing.store(true, Ordering::SeqCst);
        for (_, cancel) in self.inner.live.lock().unwrap().values() {
            let _ = cancel.send(true);
        }
    }

    /// Starts each ready task whose bot is free, the oldest first. Call it on a timer too: a bot
    /// that was busy elsewhere may be free now.
    pub fn tick(&self) {
        if !self.inner.links.turns.ready() || tokio::runtime::Handle::try_current().is_err() {
            return;
        }
        let tasks = self.list();
        let mut taken: Vec<String> = tasks.iter().filter(|t| t.state == State::Working).filter_map(|t| t.bot_id.clone()).collect();
        for t in tasks.iter().filter(|t| t.state == State::Ready) {
            let Some(bot) = t.bot_id.clone() else { continue };
            // One whose bot is gone waits for another. The person sees whose it was.
            if taken.contains(&bot) || self.inner.links.crew.bot(&bot).is_none_or(|b| b.archived) || self.inner.links.desk.bot_busy(&bot) {
                continue;
            }
            taken.push(bot.clone());
            let me = self.clone();
            let id = t.id;
            // Its turn is listed before anyone else can look.
            let (cancel, stop) = watch::channel(false);
            let turn_id = Uuid::new_v4();
            if self.inner.live.lock().unwrap().insert(id, (turn_id, cancel)).is_some() {
                continue;
            }
            let ours = self.change(|tasks| {
                let t = tasks.iter_mut().find(|t| t.id == id && t.state == State::Ready).ok_or("It changed.")?;
                t.state = State::Working;
                Ok(())
            });
            if ours.is_err() {
                self.inner.live.lock().unwrap().remove(&id);
                continue;
            }
            tokio::spawn(async move { me.work(id, bot, turn_id, stop).await });
        }
    }

    async fn work(&self, id: Uuid, bot: String, turn_id: Uuid, stop: watch::Receiver<bool>) {
        let links = &self.inner.links;
        let tasks = self.list();
        let Some(t) = tasks.iter().find(|t| t.id == id) else { return };
        let thread = match t.thread_id.filter(|x| links.desk.exists(*x)) {
            Some(thread) => Ok(thread),
            None => links.desk.open_chat(&bot, &t.title),
        };
        let outcome = match thread {
            Err(why) => Err(why),
            Ok(thread) => {
                let _ = self.change(|tasks| {
                    if let Some(t) = tasks.iter_mut().find(|t| t.id == id) {
                        t.thread_id = Some(thread);
                    }
                    Ok(())
                });
                self.inner.settled.lock().unwrap().remove(&thread);
                let request = TurnRequest {
                    turn_id,
                    bot_id: bot,
                    thread_id: Some(thread),
                    text: brief(t, &tasks),
                    attachments: Vec::new(),
                    origin: TurnOrigin::Schedule { job_id: id },
                    engine_id: None,
                    model: None,
                    cancel: stop,
                };
                match links.turns.run_turn(request, Arc::new(NoObserver)).await {
                    Ok(done) if done.stopped_early => Ok(None),
                    Ok(done) => Ok(Some(done.reply)),
                    Err(TurnError::Stopped) => Ok(None),
                    Err(why) => Err(why.to_string()),
                }
            }
        };
        self.inner.live.lock().unwrap().remove(&id);
        if self.inner.closing.load(Ordering::SeqCst) {
            return;
        }
        self.ended(id, outcome);
        self.tick();
    }

    /// `Ok(None)`: the turn was stopped. `Err`: it could not run.
    fn ended(&self, id: Uuid, outcome: Result<Option<String>, String>) {
        let Some(t) = self.get(id).filter(|t| matches!(t.state, State::Working | State::Asking)) else { return };
        let settled = t.thread_id.and_then(|thread| self.inner.settled.lock().unwrap().remove(&thread));
        let (state, result, tries) = match (settled, outcome) {
            (Some(Settled::Done(text)), _) => (State::Done, Some(text), t.tries),
            (Some(Settled::Failed(why)), _) => (State::Failed, Some(why), t.tries),
            (Some(Settled::Ask(question)), _) => (State::Asking, Some(question), t.tries),
            (None, Ok(None)) => (State::Paused, t.result.clone(), t.tries),
            (None, Ok(Some(reply))) if !reply.trim().is_empty() => (State::Done, Some(clip(reply.trim(), RESULT_MAX)), t.tries),
            (None, other) => {
                let why = other.err().unwrap_or_else(|| "Its turn ended without an answer.".into());
                (if t.tries + 1 >= TRIES { State::Failed } else { State::Ready }, Some(why), t.tries + 1)
            }
        };
        let kept = self.change(|tasks| {
            let t = tasks.iter_mut().find(|t| t.id == id).ok_or("It is gone.")?;
            t.state = state;
            t.result = result.clone();
            t.tries = tries;
            t.finished_at = state.ended().then(now);
            Ok(t.clone())
        });
        let Ok(t) = kept else { return };
        let name = t.bot_id.as_deref().map(|b| self.inner.links.crew.name_of(b)).unwrap_or_default();
        let (kind, title) = match state {
            State::Done => (NewsKind::News, format!("{name} finished: {}", t.title)),
            State::Failed => (NewsKind::NeedsFixing, format!("{name} could not finish: {}", t.title)),
            State::Asking => (NewsKind::Question, format!("{name} asks about: {}", t.title)),
            _ => return self.inner.links.news.settle(&format!("task:{id}")),
        };
        self.inner.links.news.tell(News {
            kind,
            title: short(&title, 160),
            body: result.unwrap_or_default(),
            bot_id: t.bot_id.clone(),
            thread_id: t.thread_id,
            key: Some(format!("task:{id}")),
        });
    }

    /// The host passes on `turn.finished`. The person's answer in a task's chat starts a turn that
    /// is not the board's own: its end settles the task too.
    pub fn turn_finished(&self, thread: Uuid, turn_id: Uuid, stopped: bool, reply: &str) {
        if self.inner.live.lock().unwrap().values().any(|(t, _)| *t == turn_id) {
            return;
        }
        let Some(t) = self.list().into_iter().find(|t| t.thread_id == Some(thread) && t.state == State::Asking) else { return };
        // Stopped or silent: the question stays open.
        if stopped || reply.trim().is_empty() {
            return;
        }
        self.ended(t.id, Ok(Some(reply.into())));
        self.tick();
    }
}

fn brief(t: &Task, all: &[Task]) -> String {
    let mut text = format!(
        "This task is yours: \"{}\". Do the work, then say what came of it: that reply settles the task. If you cannot finish it, use the tool task_update with state \"failed\" and say why. To ask the person something first, use it with state \"ask\"; the answer comes here.",
        t.title
    );
    let before: Vec<String> = all
        .iter()
        .filter(|b| t.after.contains(&b.id))
        .map(|b| format!("- \"{}\": {}", b.title, b.result.as_deref().unwrap_or("done")))
        .collect();
    if !before.is_empty() {
        text.push_str(&format!("\n\nWhat the tasks before it came to:\n{}", before.join("\n")));
    }
    if !t.notes.is_empty() {
        text.push_str(&format!("\n\nThe work:\n{}", t.notes));
    }
    text
}
