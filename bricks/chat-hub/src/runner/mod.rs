//! Runs bots' turns (`turn.run/v1`).
//!
//! One turn at a time in a chat; many chats, also of one bot, at once. A message to a busy chat
//! waits in the queue, which survives a restart. [`turn`] is one turn from start to end, [`room`]
//! fits it into the AI's memory, [`port`] is for callers that wait, [`live`] is what a page sees of it, [`history`] is the chat as an
//! AI reads it, and [`side`] is the small work beside turns: names, summaries, `/context`.

mod history;
mod live;
mod port;
mod room;
mod side;
mod turn;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use chrono::{DateTime, Utc};
use engine_port::Steering;
use infer_port::TokenUsage;
use serde::Serialize;
use serde_json::{Value, json};
use tokio::sync::{oneshot, watch};
use turn_port::{ApprovalAskPort, ToolProviderPort, TurnError, TurnObserver, TurnOrigin, TurnOutcome};
use uuid::Uuid;

use crate::links::{ChatEngine, ChatHost};
use crate::queue::QueuedTurn;
use crate::threads::{ChatAttachment, ChatMessage, NewMessage};
use crate::{ChatHubError, SqliteChatHub, ThreadPatch, titles};
use live::{Live, LiveTool};
pub use port::TurnRunnerHandle;
use turn::Ended;

/// What the bot is told when it continues.
const PICK_UP: &str = "Your last turn was cut short before it finished. If the task isn't done, carry on from where you stopped; if it is, say so in a line.";
const MOST_ATTACHMENTS: usize = 20;
const MOST_TEXT: usize = 1_000_000;

#[derive(Debug, Clone)]
pub struct RunnerSettings {
    /// Catbot's own folder: checkpoints, and the default folder of each bot.
    pub home: PathBuf,
    /// "Memory per chat" for a model on this computer, where the bot has no size of its own.
    pub local_window: u32,
    /// The first wait before a model that does the same step over and over goes on. It doubles.
    pub first_wait: Duration,
    /// Give new chats a better name than their first words.
    pub name_chats: bool,
}

impl RunnerSettings {
    pub fn new(home: PathBuf) -> Self {
        Self { home, local_window: 16_384, first_wait: Duration::from_secs(2), name_chats: true }
    }
}

/// The bricks that the host gives the runner.
#[derive(Clone)]
pub struct RunnerLinks {
    pub engine: Arc<dyn ChatEngine>,
    pub tools: Arc<dyn ToolProviderPort>,
    /// The same tools for a model with a short memory.
    pub tools_on_demand: Arc<dyn ToolProviderPort>,
    pub asks: Arc<dyn ApprovalAskPort>,
    pub host: Arc<dyn ChatHost>,
}

/// A message for a bot.
#[derive(Debug, Clone, Default)]
pub struct NewTurn {
    pub turn_id: Option<Uuid>,
    pub bot_id: String,
    /// None: the bot's Main chat.
    pub thread_id: Option<Uuid>,
    pub text: String,
    pub attachments: Vec<Uuid>,
    pub engine_id: Option<String>,
    pub model: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Submitted {
    pub turn_id: Uuid,
    pub thread_id: Uuid,
    pub message: ChatMessage,
    /// The chat is busy: this waits its turn.
    pub queued: bool,
}

/// A turn that runs or waits, for a page opened in the middle.
#[derive(Debug, Clone, Serialize)]
pub struct TurnView {
    pub turn_id: Uuid,
    pub bot_id: String,
    pub thread_id: Uuid,
    pub state: &'static str,
    pub started_at: DateTime<Utc>,
    /// The last event this view holds.
    pub seq: u64,
    pub text: String,
    pub thinking: String,
    pub tools: Vec<LiveTool>,
    pub notices: Vec<String>,
}

/// The finished turn as its waiter gets it.
type Finished = Result<(TurnOutcome, ChatMessage), TurnError>;

/// Who waits for a turn, and who watches it.
type Waiter = (oneshot::Sender<Finished>, Arc<dyn TurnObserver>);

/// Words put into a running turn, until the turn stops taking them.
#[derive(Default)]
pub(crate) struct Said {
    words: Vec<String>,
    closed: bool,
}

struct Running {
    turn_id: Uuid,
    bot_id: String,
    started_at: DateTime<Utc>,
    cancel: watch::Sender<bool>,
    live: Arc<Live>,
    said: Arc<Mutex<Said>>,
    steering: Steering,
    /// The AI runs its own tools, so words go to it directly or not at all.
    by_program: Arc<AtomicBool>,
    /// Compacting, not a turn.
    side_work: bool,
}

pub struct TurnRunner {
    hub: Arc<SqliteChatHub>,
    links: RunnerLinks,
    settings: RunnerSettings,
    running: Mutex<HashMap<Uuid, Running>>,
    waiting: Mutex<HashMap<Uuid, Waiter>>,
    closing: AtomicBool,
    idle: tokio::sync::Notify,
}

fn refused(words: &str) -> ChatHubError {
    ChatHubError::Refused(words.into())
}

fn some_word(word: Option<String>) -> Option<String> {
    word.map(|w| w.trim().to_string()).filter(|w| !w.is_empty())
}

impl TurnRunner {
    pub fn new(hub: Arc<SqliteChatHub>, links: RunnerLinks, settings: RunnerSettings) -> Arc<Self> {
        Arc::new(Self {
            hub,
            links,
            settings,
            running: Mutex::default(),
            waiting: Mutex::default(),
            closing: AtomicBool::new(false),
            idle: tokio::sync::Notify::new(),
        })
    }

    fn running(&self) -> MutexGuard<'_, HashMap<Uuid, Running>> {
        self.running.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn publish(&self, topic: &str, payload: Value) {
        self.links.host.publish(topic, payload);
    }

    fn thread_changed(&self, thread_id: Uuid, bot_id: &str) {
        self.publish("thread.changed", json!({ "thread_id": thread_id, "bot_id": bot_id }));
    }

    /// After a start: turns that ran when Catbot closed are shown as cut short, and what waited
    /// goes on.
    pub fn resume(self: &Arc<Self>) -> Result<(), ChatHubError> {
        let mut chats = Vec::new();
        for turn in self.hub.queue()? {
            if self.running().contains_key(&turn.thread_id) {
                continue;
            }
            if turn.running || !turn.survives {
                let text = if turn.partial.trim().is_empty() { "(Catbot was closed before this answer.)".into() } else { turn.partial.clone() };
                self.hub.add_message(
                    turn.thread_id,
                    &NewMessage {
                        role: "assistant".into(),
                        sender: format!("@{}", turn.bot_id),
                        content: text,
                        notices: vec!["Catbot was closed while this turn ran.".into()],
                        turn_id: Some(turn.turn_id),
                        stopped_early: true,
                        ..NewMessage::default()
                    },
                )?;
                self.hub.turn_done(turn.turn_id)?;
            }
            chats.push(turn.thread_id);
        }
        for chat in chats {
            self.pump(chat);
        }
        Ok(())
    }

    /// Saves a message and answers at once; the turn runs by itself.
    pub fn submit(self: &Arc<Self>, new: NewTurn) -> Result<Submitted, ChatHubError> {
        self.put(new, TurnOrigin::Person, "You", None)
    }

    fn put(self: &Arc<Self>, new: NewTurn, origin: TurnOrigin, sender: &str, waiter: Option<Waiter>) -> Result<Submitted, ChatHubError> {
        if self.closing.load(Ordering::SeqCst) {
            return Err(refused("Catbot is closing."));
        }
        let text = new.text.trim();
        if text.is_empty() && new.attachments.is_empty() {
            return Err(refused("Write a message first."));
        }
        if text.len() > MOST_TEXT {
            return Err(refused("This message is too long. Attach it as a file instead."));
        }
        if new.attachments.len() > MOST_ATTACHMENTS {
            return Err(ChatHubError::Refused(format!("A message takes at most {MOST_ATTACHMENTS} files.")));
        }
        let bot = self.hub.get_bot(&new.bot_id)?;
        let thread = match new.thread_id {
            Some(id) => self.hub.get_thread(id).ok().filter(|t| t.bot_id == bot.bot_id).ok_or(ChatHubError::UnknownThread(id))?,
            None => self.hub.ensure_default_thread(&bot.bot_id)?,
        };
        let mut attachments = Vec::new();
        for id in &new.attachments {
            let file = self.links.host.asset(*id).ok_or_else(|| refused("An attached file is gone. Attach it again."))?;
            attachments.push(ChatAttachment { asset_id: *id, name: file.name, mime: file.mime, bytes: file.bytes });
        }
        if thread.archived {
            self.hub.patch_thread(thread.thread_id, &ThreadPatch { archived: Some(false), ..Default::default() })?;
        }
        if self.hub.last_said(thread.thread_id)?.is_none() && !text.is_empty() {
            self.hub.auto_name(thread.thread_id, &titles::from_message(text))?;
        }
        if origin == TurnOrigin::Person && !thread.draft.is_empty() {
            self.hub.set_draft(thread.thread_id, "")?;
        }
        let turn_id = new.turn_id.unwrap_or_else(Uuid::new_v4);
        let message = self.hub.add_message(
            thread.thread_id,
            &NewMessage {
                role: "user".into(),
                sender: sender.into(),
                content: text.into(),
                attachments,
                turn_id: Some(turn_id),
                ..NewMessage::default()
            },
        )?;
        let queued = self.hub.enqueue(&QueuedTurn {
            turn_id,
            thread_id: thread.thread_id,
            bot_id: bot.bot_id.clone(),
            message_id: message.id,
            running: false,
            engine_id: some_word(new.engine_id),
            model: some_word(new.model),
            origin,
            survives: waiter.is_none(),
            partial: String::new(),
            created_at: message.created_at,
        });
        if let Err(e) = queued {
            self.hub.delete_message(message.id)?;
            return Err(e);
        }
        if let Some(waiter) = waiter {
            self.waiting.lock().unwrap_or_else(|e| e.into_inner()).insert(turn_id, waiter);
        }
        self.thread_changed(thread.thread_id, &bot.bot_id);
        self.pump(thread.thread_id);
        let queued = self.running().get(&thread.thread_id).is_some_and(|r| r.turn_id != turn_id);
        if queued {
            self.publish("queue.changed", json!({ "thread_id": thread.thread_id }));
        }
        Ok(Submitted { turn_id, thread_id: thread.thread_id, message, queued })
    }

    /// Starts the chat's next waiting turn, if nothing runs there.
    fn pump(self: &Arc<Self>, thread_id: Uuid) {
        if self.closing.load(Ordering::SeqCst) {
            return;
        }
        let turn = {
            let mut running = self.running();
            if running.contains_key(&thread_id) {
                return;
            }
            let next = match self.hub.take_next(thread_id) {
                Ok(Some(next)) => next,
                Ok(None) => return,
                Err(e) => {
                    eprintln!("catbot: the queue of a chat could not be read ({e})");
                    return;
                }
            };
            let watcher = self.waiting.lock().unwrap_or_else(|e| e.into_inner()).get(&next.turn_id).map(|(_, observer)| observer.clone());
            running.insert(thread_id, self.new_running(next.turn_id, thread_id, &next.bot_id, watcher, false));
            next
        };
        self.publish("turn.started", json!({ "turn_id": turn.turn_id, "thread_id": thread_id, "bot_id": turn.bot_id, "origin": turn.origin }));
        self.publish("queue.changed", json!({ "thread_id": thread_id }));
        let me = Arc::clone(self);
        tokio::spawn(async move {
            // In a task of its own, so a fault there still ends the turn properly.
            let (runner, row) = (Arc::clone(&me), turn.clone());
            let ended = tokio::spawn(async move { runner.run_one(&row).await })
                .await
                .unwrap_or_else(|_| Ended::failed("Something went wrong inside Catbot during this turn."));
            me.finish(turn, ended).await;
        });
    }

    fn new_running(&self, turn_id: Uuid, thread_id: Uuid, bot_id: &str, watcher: Option<Arc<dyn TurnObserver>>, side_work: bool) -> Running {
        Running {
            turn_id,
            bot_id: bot_id.into(),
            started_at: Utc::now(),
            cancel: watch::channel(false).0,
            live: Arc::new(Live::new(turn_id, thread_id, bot_id, self.links.host.clone(), watcher)),
            said: Arc::default(),
            steering: Steering::default(),
            by_program: Arc::default(),
            side_work,
        }
    }

    /// Saves what the turn gave, tells everyone, and lets the next one go.
    async fn finish(self: &Arc<Self>, turn: QueuedTurn, ended: Ended) {
        self.links.host.turn_ended(turn.turn_id);
        let live = self.running().get(&turn.thread_id).map(|r| r.live.clone());
        let (said, trace, notices) = live.map(|l| l.taken()).unwrap_or_default();
        let content = match (said.trim(), &ended.error) {
            ("", Some(error)) => error.clone(),
            ("", None) if ended.stopped => "(Stopped.)".into(),
            ("", None) => "(The AI gave no answer.)".into(),
            (text, _) => text.to_string(),
        };
        let mut notices = notices;
        if let Some(error) = ended.error.as_ref().filter(|e| **e != content) {
            notices.push(error.clone());
        }
        let stopped_early = ended.stopped || ended.error.is_some();
        let saved = self.hub.add_message(
            turn.thread_id,
            &NewMessage {
                role: "assistant".into(),
                sender: format!("@{}", turn.bot_id),
                content,
                slot_id: Some(format!("{}:{}", ended.engine_id, ended.model)),
                usage: Some(TokenUsage {
                    prompt_tokens: ended.usage.prompt_tokens,
                    cached_prompt_tokens: ended.usage.cached_prompt_tokens,
                    completion_tokens: ended.usage.completion_tokens,
                }),
                tool_trace: trace,
                attachments: ended.attachments.clone(),
                notices,
                turn_id: Some(turn.turn_id),
                stopped_early,
                detail: None,
            },
        );
        let _ = self.hub.turn_done(turn.turn_id);
        if let (Ok(message), Some(kept)) = (&saved, &ended.kept) {
            let _ = match kept {
                Ok(session) => self.hub.save_session(turn.thread_id, &session.engine_id, &session.id, message.id),
                Err(engine_id) => self.hub.forget_session(turn.thread_id, engine_id),
            };
        }
        self.running().remove(&turn.thread_id);
        let result: Finished = match (saved, &ended.error) {
            (Ok(message), None) => Ok((
                TurnOutcome {
                    turn_id: turn.turn_id,
                    thread_id: turn.thread_id,
                    message_id: message.id,
                    reply: message.content.clone(),
                    engine_id: ended.engine_id.clone(),
                    model: ended.model.clone(),
                    stopped_early,
                },
                message,
            )),
            (Ok(message), Some(error)) => {
                self.tell_finished(&turn, false, stopped_early, Some(error), Some(&message));
                Err(TurnError::Failed(error.clone()))
            }
            (Err(ChatHubError::Sqlite(_)), _) if self.hub.get_thread(turn.thread_id).is_err() => {
                // The person deleted the chat while the turn ran.
                self.tell_finished(&turn, false, true, None, None);
                Err(TurnError::UnknownThread(turn.thread_id))
            }
            (Err(e), _) => {
                self.tell_finished(&turn, false, true, Some(&format!("The answer could not be saved: {e}")), None);
                Err(TurnError::Failed(e.to_string()))
            }
        };
        if let Ok((_, message)) = &result {
            self.tell_finished(&turn, true, stopped_early, None, Some(message));
        }
        let good = result.is_ok() && !stopped_early;
        let waiter = self.waiting.lock().unwrap_or_else(|e| e.into_inner()).remove(&turn.turn_id);
        if let Some((done, _)) = waiter {
            let _ = done.send(result);
        }
        self.thread_changed(turn.thread_id, &turn.bot_id);
        self.idle.notify_waiters();
        self.pump(turn.thread_id);
        if good && self.settings.name_chats {
            self.name_chat(&turn).await;
        }
    }

    fn tell_finished(&self, turn: &QueuedTurn, ok: bool, stopped_early: bool, error: Option<&String>, message: Option<&ChatMessage>) {
        self.publish(
            "turn.finished",
            json!({
                "turn_id": turn.turn_id, "thread_id": turn.thread_id, "bot_id": turn.bot_id,
                "ok": ok, "stopped_early": stopped_early, "error": error, "message": message,
            }),
        );
    }

    /// Stops a turn. One that still waits is taken back, with its message. False: no such turn.
    pub fn stop(&self, turn_id: Uuid) -> bool {
        {
            let running = self.running();
            if let Some(found) = running.values().find(|r| r.turn_id == turn_id) {
                found.cancel.send_replace(true);
                return true;
            }
        }
        let Ok(Some(turn)) = self.hub.unqueue(turn_id) else { return false };
        let _ = self.hub.delete_message(turn.message_id);
        self.publish("queue.changed", json!({ "thread_id": turn.thread_id }));
        self.tell_finished(&turn, false, true, None, None);
        self.thread_changed(turn.thread_id, &turn.bot_id);
        if let Some((done, _)) = self.waiting.lock().unwrap_or_else(|e| e.into_inner()).remove(&turn_id) {
            let _ = done.send(Err(TurnError::Stopped));
        }
        true
    }

    /// Stops everything a bot runs now. What waits goes on.
    pub fn stop_bot(&self, bot_id: &str) -> usize {
        let ids: Vec<Uuid> = self.running().values().filter(|r| r.bot_id == bot_id).map(|r| r.turn_id).collect();
        ids.into_iter().filter(|id| self.stop(*id)).count()
    }

    pub fn busy(&self, thread_id: Uuid) -> bool {
        self.running().contains_key(&thread_id)
    }

    /// Whether any turn of this bot runs, in any chat: they share its folder.
    pub fn bot_busy(&self, bot_id: &str) -> bool {
        self.running().values().any(|r| r.bot_id == bot_id)
    }

    /// Puts words into a running turn. False: it can't take them, so they wait as a new message.
    pub async fn steer(self: &Arc<Self>, turn_id: Uuid, text: &str) -> Result<bool, ChatHubError> {
        let text = text.trim();
        if text.is_empty() {
            return Err(refused("Write a message first."));
        }
        // Looked up first: the turn may end while its AI is asked to take the words.
        let runs = self.running().iter().find(|(_, r)| r.turn_id == turn_id && !r.side_work).map(|(chat, r)| (*chat, r.bot_id.clone()));
        if self.steer_running(turn_id, text).await? {
            return Ok(true);
        }
        let waits = || self.hub.queue().map(|q| q.into_iter().find(|t| t.turn_id == turn_id).map(|t| (t.thread_id, t.bot_id)));
        let Some((thread_id, bot_id)) = runs.map_or_else(waits, |found| Ok(Some(found)))? else {
            return Err(refused("That turn is over. Send your words as a new message."));
        };
        self.submit(NewTurn { bot_id, thread_id: Some(thread_id), text: text.into(), ..NewTurn::default() })?;
        Ok(false)
    }

    /// Puts words into a turn that runs now, or nowhere: false when it can't take them.
    pub async fn steer_running(&self, turn_id: Uuid, text: &str) -> Result<bool, ChatHubError> {
        let found = {
            let running = self.running();
            running
                .iter()
                .find(|(_, r)| r.turn_id == turn_id && !r.side_work)
                .map(|(chat, r)| (*chat, r.bot_id.clone(), r.said.clone(), r.steering.clone(), r.by_program.load(Ordering::SeqCst)))
        };
        let Some((thread_id, bot_id, said, steering, by_program)) = found else { return Ok(false) };
        let took = if by_program {
            steering.send(text).await
        } else {
            let mut said = said.lock().unwrap_or_else(|e| e.into_inner());
            if !said.closed {
                said.words.push(text.to_string());
            }
            !said.closed
        };
        if !took {
            return Ok(false);
        }
        self.hub.add_message(
            thread_id,
            &NewMessage { role: "user".into(), sender: "You".into(), content: text.into(), turn_id: Some(turn_id), ..NewMessage::default() },
        )?;
        self.thread_changed(thread_id, &bot_id);
        Ok(true)
    }

    /// Goes on after a turn that stopped early.
    pub fn continue_thread(self: &Arc<Self>, thread_id: Uuid) -> Result<Submitted, ChatHubError> {
        let thread = self.hub.get_thread(thread_id)?;
        if self.busy(thread_id) {
            return Err(refused("The bot is already working here."));
        }
        let last = self.hub.last_said(thread_id)?;
        if !last.is_some_and(|m| m.role == "assistant" && m.stopped_early) {
            return Err(refused("There is nothing to continue: the last turn finished."));
        }
        let new = NewTurn { bot_id: thread.bot_id, thread_id: Some(thread_id), text: PICK_UP.into(), ..NewTurn::default() };
        self.put(new, TurnOrigin::Person, "Catbot", None)
    }

    /// Every turn that runs or waits.
    pub fn turns(&self) -> Result<Vec<TurnView>, ChatHubError> {
        let mut out: Vec<TurnView> = self
            .running()
            .iter()
            .filter(|(_, r)| !r.side_work)
            .map(|(thread_id, r)| r.live.view(r.started_at, *thread_id))
            .collect();
        out.sort_by_key(|t| t.started_at);
        let waits = self.hub.queue()?;
        out.extend(waits.into_iter().filter(|t| !t.running).map(|t| TurnView {
            turn_id: t.turn_id,
            bot_id: t.bot_id,
            thread_id: t.thread_id,
            state: "queued",
            started_at: t.created_at,
            seq: 0,
            text: String::new(),
            thinking: String::new(),
            tools: Vec::new(),
            notices: Vec::new(),
        }));
        Ok(out)
    }

    /// Stops what runs and waits a moment for it to be saved. What waits goes on after a start.
    pub async fn close(&self, patience: Duration) {
        self.closing.store(true, Ordering::SeqCst);
        for running in self.running().values() {
            running.cancel.send_replace(true);
        }
        let empty = async {
            loop {
                let changed = self.idle.notified();
                if self.running().is_empty() {
                    return;
                }
                let _ = tokio::time::timeout(Duration::from_millis(50), changed).await;
            }
        };
        let _ = tokio::time::timeout(patience, empty).await;
    }
}
