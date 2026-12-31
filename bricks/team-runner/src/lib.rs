//! Runs the hand-offs between bots (`team.run/v1`).
//!
//! A hand-off waits in its bot's queue, runs in a chat of its own, and its report goes back to the
//! bot that asked, in the chat it asked in, where that bot goes on with it. The person sees one line
//! for each hand-off and can open its chat, stop it or steer it.
//!
//! The records belong to whoever gives [`HandoffStorePort`]; the turns to whoever gives
//! `TurnRunnerPort`.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use crew_port::{CrewLinks, News, NewsKind, SteerPort, short};
use serde_json::{Value, json};
use team_port::{Handoff, HandoffChange, HandoffKind, HandoffState, HandoffStorePort, NewHandoff};
use tokio::sync::{oneshot, watch};
use uuid::Uuid;

mod tools;
mod work;

pub const CONTRACT: &str = "team.run/v1";

/// The longest a bot waits for the answer to a question. After that the answer comes as a report.
const CONSULT_WAIT: std::time::Duration = std::time::Duration::from_secs(10 * 60);

/// Who asks for a hand-off, and where.
#[derive(Debug, Clone)]
pub struct Asker {
    pub bot_id: String,
    pub thread_id: Option<Uuid>,
    pub turn_id: Uuid,
}

struct Live {
    turn_id: Uuid,
    cancel: watch::Sender<bool>,
}

/// A turn that brings a bot its reports, and the chain it belongs to: its limits go on.
struct ReportTurn {
    root_id: Uuid,
    depth: u32,
    cancel: watch::Sender<bool>,
}

pub(crate) struct Inner {
    store: Arc<dyn HandoffStorePort>,
    links: CrewLinks,
    steerer: RwLock<Option<Arc<dyn SteerPort>>>,
    /// The turns that work now, by hand-off.
    live: Mutex<HashMap<Uuid, Live>>,
    report_turns: Mutex<HashMap<Uuid, ReportTurn>>,
    /// Chats and turns whose reports are on their way back now.
    reporting: Mutex<HashSet<(Uuid, Option<Uuid>)>>,
    /// Bots that wait for an answer inside their own turn.
    askers: Mutex<HashMap<Uuid, oneshot::Sender<Handoff>>>,
    /// Open questions to the person, by question.
    asks: Mutex<HashMap<Uuid, Uuid>>,
    /// Held while deciding whether a bot's reports are all in.
    deciding: Mutex<()>,
    /// Serializes lookup-or-create of private chats between a pair of bots so concurrent
    /// hand-offs reuse the same thread instead of racing to open duplicates.
    opening_chat: Mutex<()>,
    consult_wait: Mutex<std::time::Duration>,
    /// Catbot closes: what ends now was cut off, and the next start says so.
    closing: AtomicBool,
}

#[derive(Clone)]
pub struct TeamRunner {
    pub(crate) inner: Arc<Inner>,
}

impl TeamRunner {
    pub fn new(store: Arc<dyn HandoffStorePort>, links: CrewLinks) -> Self {
        Self {
            inner: Arc::new(Inner {
                store,
                links,
                steerer: RwLock::default(),
                live: Mutex::default(),
                report_turns: Mutex::default(),
                reporting: Mutex::default(),
                askers: Mutex::default(),
                asks: Mutex::default(),
                deciding: Mutex::default(),
                opening_chat: Mutex::default(),
                consult_wait: Mutex::new(CONSULT_WAIT),
                closing: AtomicBool::new(false),
            }),
        }
    }

    /// Without one, words for a running hand-off wait for its turn to end.
    pub fn connect_steer(&self, steerer: Arc<dyn SteerPort>) {
        *self.inner.steerer.write().unwrap() = Some(steerer);
    }

    /// Call once at start, before `pump`. Work that was cut off is marked so and offered again;
    /// reports that did not get back are sent. Queued work goes on by itself.
    pub fn recover(&self) {
        for h in self.inner.store.unsettled() {
            match h.state {
                HandoffState::Queued => {}
                HandoffState::Running | HandoffState::WaitingForYes => {
                    self.inner.end(&h, HandoffState::Failed, None, Some("Catbot closed while this ran.".into()), true);
                    // The person decides. The bot that asked hears of it once it has run again.
                    let _ = self.inner.set(h.task_id, HandoffChange { reported: Some(true), ..HandoffChange::default() });
                    self.inner.needs_fixing(&h, "Catbot closed while this ran. Run it again, or leave it.");
                }
                _ => {}
            }
        }
    }

    /// Starts what can start. Cheap: call it after anything that may have made room, and on a timer.
    /// Needs a tokio runtime.
    pub fn pump(&self) {
        let inner = &self.inner;
        if !inner.links.turns.ready() || inner.closing.load(Ordering::SeqCst) {
            return;
        }
        for h in inner.store.claim(inner.store.rules().per_bot) {
            inner.changed(&h);
            let me = self.clone();
            tokio::spawn(async move { me.work(h).await });
        }
        for h in inner.store.unsettled() {
            if h.state.ended() && !h.reported {
                self.bring_back(&h);
            }
        }
    }

    pub fn list(&self, limit: usize) -> Vec<Handoff> {
        self.inner.store.list(limit)
    }

    pub fn get(&self, task_id: Uuid) -> Option<Handoff> {
        self.inner.store.get(task_id)
    }

    /// Stops one hand-off and those it asked for itself. Others go on.
    pub fn stop(&self, task_id: Uuid) -> bool {
        let inner = &self.inner;
        let Some(h) = inner.store.get(task_id) else { return false };
        for child in inner.store.of_root(h.root_id) {
            if child.parent_id == Some(task_id) && !child.state.ended() {
                self.stop(child.task_id);
            }
        }
        if !inner.end(&h, HandoffState::Stopped, None, Some("The person stopped it.".into()), true) {
            return false;
        }
        if let Some(live) = inner.live.lock().unwrap().get(&task_id) {
            let _ = live.cancel.send(true);
        }
        self.settled(task_id);
        true
    }

    /// Words for a hand-off. True: they went into the turn that runs. False: its bot gets them as
    /// soon as that turn ends. None: it has ended.
    pub async fn steer(&self, task_id: Uuid, text: &str) -> Option<bool> {
        let text = text.trim();
        let h = self.inner.store.get(task_id).filter(|h| !h.state.ended())?;
        let turn = self.inner.live.lock().unwrap().get(&h.task_id).map(|l| l.turn_id);
        let steerer = self.inner.steerer.read().unwrap().clone();
        if let (Some(turn), Some(steerer)) = (turn, steerer)
            && steerer.steer(turn, text).await
        {
            return Some(true);
        }
        self.inner.store.queue_words(task_id, text);
        Some(false)
    }

    /// Runs one again that failed or was stopped, in the same chat.
    pub fn retry(&self, task_id: Uuid) -> Result<Handoff, String> {
        let h = self.inner.store.get(task_id).ok_or("There is no such hand-off.")?;
        if !h.state.ended() || !h.can_retry {
            return Err("This one cannot run again.".into());
        }
        let h = self
            .inner
            .set(
                task_id,
                HandoffChange {
                    state: Some(HandoffState::Queued),
                    turn_id: Some(None),
                    error: Some(None),
                    can_retry: Some(false),
                    reported: Some(false),
                    ..HandoffChange::default()
                },
            )
            .ok_or("It changed just now. Try again.")?;
        self.inner.links.news.settle(&key(task_id));
        self.pump();
        Ok(h)
    }

    /// The host passes on `ask.opened`: a hand-off's bot waits for the person.
    pub fn ask_opened(&self, ask_id: Uuid, turn_id: Uuid) {
        if let Some(h) = self.inner.store.by_turn(turn_id).filter(|h| !h.state.ended()) {
            self.inner.asks.lock().unwrap().insert(ask_id, h.task_id);
            self.inner.set(h.task_id, HandoffChange { state: Some(HandoffState::WaitingForYes), ..HandoffChange::default() });
        }
    }

    /// The host passes on `ask.closed`.
    pub fn ask_closed(&self, ask_id: Uuid) {
        let mut asks = self.inner.asks.lock().unwrap();
        let Some(task) = asks.remove(&ask_id) else { return };
        let more = asks.values().any(|t| *t == task);
        drop(asks);
        if !more && self.inner.store.get(task).is_some_and(|h| h.state == HandoffState::WaitingForYes) {
            self.inner.set(task, HandoffChange { state: Some(HandoffState::Running), ..HandoffChange::default() });
        }
    }

    /// Stops all work, for shutdown. The records stay "running", and the next start says what was
    /// cut off.
    pub fn shut_down(&self) {
        self.inner.closing.store(true, Ordering::SeqCst);
        for live in self.inner.live.lock().unwrap().values() {
            let _ = live.cancel.send(true);
        }
        for turn in self.inner.report_turns.lock().unwrap().values() {
            let _ = turn.cancel.send(true);
        }
    }

    /// Puts work in another bot's queue, if the limits allow it.
    pub fn delegate(&self, asker: &Asker, to: &str, goal: &str, context: Value, follow_up: Option<Uuid>) -> Result<Handoff, String> {
        self.hand(asker, to, goal, context, follow_up, HandoffKind::Delegate, |_| {})
    }

    #[allow(clippy::too_many_arguments)]
    fn hand(
        &self,
        asker: &Asker,
        to: &str,
        goal: &str,
        context: Value,
        follow_up: Option<Uuid>,
        kind: HandoffKind,
        before: impl FnOnce(Uuid),
    ) -> Result<Handoff, String> {
        let inner = &self.inner;
        let crew = &inner.links.crew;
        let target = crew.find(to).ok_or_else(|| format!("There is no bot called {to}."))?;
        if target.archived {
            return Err(format!("{} is archived.", target.name));
        }
        if target.id == asker.bot_id {
            return Err("That is you. Do it yourself.".into());
        }
        let goal = goal.trim();
        if goal.is_empty() {
            return Err("Say what you need.".into());
        }
        // Where in a chain the asker is.
        let parent = inner.store.by_turn(asker.turn_id);
        let chain = inner.report_turns.lock().unwrap().get(&asker.turn_id).map(|t| (t.root_id, t.depth));
        let (root_id, depth) = match (&parent, chain) {
            (Some(p), _) => (p.root_id, p.depth + 1),
            (None, Some((root, depth))) => (root, depth + 1),
            (None, None) => (asker.turn_id, 1),
        };
        let so_far = inner.store.of_root(root_id);
        // A bot up the chain waits for this one: work for it would go round in a circle.
        let mut up = parent.clone();
        while let Some(p) = up {
            if p.from_bot == target.id {
                return Err(format!(
                    "{} asked for this work and waits for your report. Put what you need from {} in your reply.",
                    target.name, target.name
                ));
            }
            up = p.parent_id.and_then(|id| inner.store.get(id));
        }
        if so_far.iter().any(|h| !h.state.ended() && h.to_bot == target.id && h.goal == goal) {
            return Err(format!("{} is already on that.", target.name));
        }
        let rules = inner.store.rules();
        let me = crew.name_of(&asker.bot_id);
        let held = if rules.unlimited {
            None
        } else if depth > rules.depth {
            Some(format!("{me} asked {} to help, but hand-offs go only {} deep.", target.name, rules.depth))
        } else if so_far.len() as u32 >= rules.replies {
            Some(format!("{me} asked {} to help, but one message brings at most {} hand-offs.", target.name, rules.replies))
        } else {
            None
        };
        if let Some(why) = held {
            if let Some(thread) = asker.thread_id {
                inner.links.desk.note(thread, &why, &json!({ "handoff_held": true }));
            }
            return Err(format!("{why} Do the rest yourself, or tell the person."));
        }
        // Reuse an explicit follow-up chat if given; otherwise check if these two bots already
        // have an active private chat going and reuse it.
        let thread_id = follow_up
            .and_then(|id| inner.store.get(id))
            .filter(|h| h.to_bot == target.id && h.from_bot == asker.bot_id)
            .and_then(|h| h.thread_id)
            .filter(|t| inner.links.desk.exists(*t))
            .or_else(|| self.existing_private_chat(&asker.bot_id, &target.id));
        let task_id = Uuid::new_v4();
        before(task_id);
        let h = inner
            .store
            .add(NewHandoff {
                task_id,
                kind,
                from_bot: asker.bot_id.clone(),
                to_bot: target.id.clone(),
                goal: goal.into(),
                context,
                from_thread: asker.thread_id,
                from_turn: Some(asker.turn_id),
                parent_id: parent.map(|p| p.task_id),
                root_id,
                depth,
                thread_id,
            })
            .map_err(|e| e.to_string())?;
        inner.changed(&h);
        self.pump();
        Ok(inner.store.get(task_id).unwrap_or(h))
    }

    /// Finds the most recent active private chat already open between `from_bot` and `to_bot`.
    pub(crate) fn existing_private_chat(&self, from_bot: &str, to_bot: &str) -> Option<Uuid> {
        let inner = &self.inner;
        inner
            .store
            .list(500)
            .into_iter()
            .filter(|h| h.from_bot == from_bot && h.to_bot == to_bot)
            .filter_map(|h| h.thread_id)
            .find(|tid| inner.links.desk.exists(*tid))
    }

    /// Asks another bot and waits for its answer.
    pub async fn consult(&self, asker: &Asker, to: &str, question: &str) -> Result<String, String> {
        let (tell, answer) = oneshot::channel();
        let mut waiting = None;
        let asked = self.hand(asker, to, question, Value::Null, None, HandoffKind::Consult, |id| {
            self.inner.askers.lock().unwrap().insert(id, tell);
            waiting = Some(Waiting { team: self.clone(), task_id: id, done: false });
        });
        let h = match asked {
            Ok(h) => h,
            Err(why) => {
                if let Some(mut w) = waiting {
                    w.done = true;
                    self.inner.askers.lock().unwrap().remove(&w.task_id);
                }
                return Err(why);
            }
        };
        let mut waiting = waiting.expect("set with the hand-off");
        let limit = *self.inner.consult_wait.lock().unwrap();
        let got = tokio::time::timeout(limit, answer).await;
        waiting.done = true;
        let name = self.inner.links.crew.name_of(&h.to_bot);
        let ended = match got {
            Ok(Ok(ended)) => Some(ended),
            _ => {
                self.inner.askers.lock().unwrap().remove(&h.task_id);
                None
            }
        };
        let Some(ended) = ended else {
            return Ok(format!("{name} still works on it. The answer comes to this chat as a message when it is ready. End your turn now."));
        };
        match (ended.state, ended.report) {
            (HandoffState::Done, Some(report)) => Ok(format!("[{name}]: {report}")),
            (_, _) => Err(format!("{name} gave no answer: {}", ended.error.unwrap_or_else(|| "it ended early".into()))),
        }
    }

    #[doc(hidden)]
    pub fn set_consult_wait(&self, wait: std::time::Duration) {
        *self.inner.consult_wait.lock().unwrap() = wait;
    }
}

/// The turn that waited for an answer went away: nobody needs the answer now.
struct Waiting {
    team: TeamRunner,
    task_id: Uuid,
    done: bool,
}

impl Drop for Waiting {
    fn drop(&mut self) {
        if !self.done {
            self.team.inner.askers.lock().unwrap().remove(&self.task_id);
            self.team.inner.set(self.task_id, HandoffChange { reported: Some(true), ..HandoffChange::default() });
            self.team.stop(self.task_id);
        }
    }
}

fn key(task_id: Uuid) -> String {
    format!("handoff:{task_id}")
}

impl Inner {
    fn set(&self, task_id: Uuid, change: HandoffChange) -> Option<Handoff> {
        let h = self.store.change(task_id, change)?;
        self.changed(&h);
        Some(h)
    }

    fn changed(&self, h: &Handoff) {
        self.links.events.publish("handoff.changed", json!({ "handoff": self.shown(h) }));
    }

    /// A hand-off as the page lists it.
    fn shown(&self, h: &Handoff) -> Value {
        let mut out = json!(h);
        out["from_name"] = json!(self.links.crew.name_of(&h.from_bot));
        out["to_name"] = json!(self.links.crew.name_of(&h.to_bot));
        out
    }

    /// False: it had ended already.
    fn end(&self, h: &Handoff, state: HandoffState, report: Option<String>, error: Option<String>, can_retry: bool) -> bool {
        self.asks.lock().unwrap().retain(|_, task| *task != h.task_id);
        self.set(
            h.task_id,
            HandoffChange {
                state: Some(state),
                turn_id: Some(None),
                report,
                error: Some(error),
                can_retry: Some(can_retry),
                ..HandoffChange::default()
            },
        )
        .is_some()
    }

    fn needs_fixing(&self, h: &Handoff, why: &str) {
        self.links.news.tell(News {
            kind: NewsKind::NeedsFixing,
            title: format!("{}: {}", self.links.crew.name_of(&h.to_bot), short(&h.goal, 80)),
            body: why.into(),
            bot_id: Some(h.to_bot.clone()),
            thread_id: h.thread_id,
            key: Some(key(h.task_id)),
        });
    }
}

impl TeamRunner {
    /// A hand-off as the page lists it.
    pub fn shown(&self, h: &Handoff) -> Value {
        self.inner.shown(h)
    }
}
