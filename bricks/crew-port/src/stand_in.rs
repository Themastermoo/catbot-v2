//! Fakes for the tests of the bricks that use these contracts.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Mutex;
use std::time::Duration;

use super::*;

/// What a fake turn does.
#[derive(Clone)]
pub enum Act {
    Say(String),
    /// Out of steps, with this much said.
    Early(String),
    Fail(String),
    /// Works until it is stopped.
    Hang,
}

pub fn say(text: &str) -> Act {
    Act::Say(text.into())
}

/// One turn the fake runner got.
#[derive(Debug, Clone)]
pub struct Seen {
    pub turn_id: Uuid,
    pub bot_id: String,
    pub thread_id: Option<Uuid>,
    pub text: String,
    pub origin: TurnOrigin,
}

/// Bots, chats, news, events and a turn runner, all in memory.
#[derive(Default)]
pub struct FakeCrew {
    pub cards: Mutex<Vec<BotCard>>,
    pub team_cards: Mutex<Vec<TeamCard>>,
    pub chats: Mutex<Vec<(Uuid, String, String)>>,
    pub archived: Mutex<Vec<Uuid>>,
    pub notes: Mutex<Vec<(Uuid, String)>>,
    pub told: Mutex<Vec<News>>,
    pub settled: Mutex<Vec<String>>,
    pub published: Mutex<Vec<(String, Value)>>,
    pub seen: Mutex<Vec<Seen>>,
    pub acts: Mutex<HashMap<String, VecDeque<Act>>>,
    pub working: Mutex<HashSet<Uuid>>,
    pub busy_bots: Mutex<HashSet<String>>,
    pub most_at_once: Mutex<usize>,
    pub steered: Mutex<Vec<(Uuid, String)>>,
    /// How long each turn takes.
    pub pace_ms: Mutex<u64>,
}

impl FakeCrew {
    /// Each bot's id is its name in small letters.
    pub fn new(names: &[&str]) -> Arc<Self> {
        let crew = Self::default();
        *crew.cards.lock().unwrap() = names
            .iter()
            .map(|n| BotCard { id: n.to_lowercase(), name: n.to_string(), ..BotCard::default() })
            .collect();
        Arc::new(crew)
    }

    /// The bot's next turns, in order. Without any left it says "ok".
    pub fn will(&self, bot: &str, acts: Vec<Act>) {
        self.acts.lock().unwrap().entry(bot.into()).or_default().extend(acts);
    }

    pub fn links(self: &Arc<Self>) -> CrewLinks {
        CrewLinks {
            crew: self.clone(),
            desk: self.clone(),
            news: self.clone(),
            events: self.clone(),
            turns: Arc::new(TurnSlot::with(self.clone())),
        }
    }

    /// As `links`, before the host has given a turn runner.
    pub fn links_without_turns(self: &Arc<Self>) -> CrewLinks {
        CrewLinks { turns: Arc::default(), ..self.links() }
    }

    pub fn turns_of(&self, bot: &str) -> Vec<Seen> {
        self.seen.lock().unwrap().iter().filter(|s| s.bot_id == bot).cloned().collect()
    }

    pub fn topics(&self) -> Vec<String> {
        self.published.lock().unwrap().iter().map(|(t, _)| t.clone()).collect()
    }
}

/// Waits for something that happens in the background, for at most five seconds.
pub async fn until(what: &str, check: impl Fn() -> bool) {
    for _ in 0..1000 {
        if check() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    panic!("still waiting: {what}");
}

impl CrewPort for FakeCrew {
    fn bots(&self) -> Vec<BotCard> {
        self.cards.lock().unwrap().clone()
    }
    fn teams(&self) -> Result<Vec<TeamCard>, String> {
        Ok(self.team_cards.lock().unwrap().clone())
    }
}

impl ChatDeskPort for FakeCrew {
    fn open_chat(&self, bot_id: &str, title: &str) -> Result<Uuid, String> {
        let id = Uuid::new_v4();
        self.chats.lock().unwrap().push((id, bot_id.into(), title.into()));
        Ok(id)
    }
    fn main_chat(&self, bot_id: &str) -> Result<Uuid, String> {
        let found = self.chats.lock().unwrap().iter().find(|(_, b, t)| b == bot_id && t == "Main").map(|c| c.0);
        found.map_or_else(|| self.open_chat(bot_id, "Main"), Ok)
    }
    fn note(&self, thread_id: Uuid, text: &str, _detail: &Value) {
        self.notes.lock().unwrap().push((thread_id, text.into()));
    }
    fn exists(&self, thread_id: Uuid) -> bool {
        self.chats.lock().unwrap().iter().any(|c| c.0 == thread_id)
            && !self.archived.lock().unwrap().contains(&thread_id)
    }
    fn busy(&self, thread_id: Uuid) -> bool {
        self.working.lock().unwrap().contains(&thread_id)
    }
    fn bot_busy(&self, bot_id: &str) -> bool {
        self.busy_bots.lock().unwrap().contains(bot_id)
    }
    fn archive(&self, thread_id: Uuid) {
        self.archived.lock().unwrap().push(thread_id);
    }
}

impl NewsPort for FakeCrew {
    fn tell(&self, news: News) {
        self.told.lock().unwrap().push(news);
    }
    fn settle(&self, key: &str) {
        self.settled.lock().unwrap().push(key.into());
    }
}

impl EventPort for FakeCrew {
    fn publish(&self, topic: &str, payload: Value) {
        self.published.lock().unwrap().push((topic.into(), payload));
    }
}

#[async_trait]
impl SteerPort for FakeCrew {
    async fn steer(&self, turn_id: Uuid, text: &str) -> bool {
        self.steered.lock().unwrap().push((turn_id, text.into()));
        true
    }
}

#[async_trait]
impl TurnRunnerPort for FakeCrew {
    async fn run_turn(&self, req: TurnRequest, _observer: Arc<dyn TurnObserver>) -> Result<TurnOutcome, TurnError> {
        if self.bot(&req.bot_id).is_none() {
            return Err(TurnError::UnknownBot(req.bot_id));
        }
        let thread_id = match req.thread_id {
            Some(t) => t,
            None => self.main_chat(&req.bot_id).map_err(TurnError::Failed)?,
        };
        let mut cancel = req.cancel.clone();
        // As chat does: one turn at a time in a chat, the next waits.
        loop {
            if *cancel.borrow() {
                return Err(TurnError::Stopped);
            }
            if self.working.lock().unwrap().insert(thread_id) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
        {
            let now = self.working.lock().unwrap().len();
            let mut most = self.most_at_once.lock().unwrap();
            *most = (*most).max(now);
        }
        self.seen.lock().unwrap().push(Seen {
            turn_id: req.turn_id,
            bot_id: req.bot_id.clone(),
            thread_id: Some(thread_id),
            text: req.text.clone(),
            origin: req.origin.clone(),
        });
        let act = self.acts.lock().unwrap().get_mut(&req.bot_id).and_then(VecDeque::pop_front).unwrap_or(say("ok"));
        let pace = *self.pace_ms.lock().unwrap();
        tokio::time::sleep(Duration::from_millis(pace)).await;
        let outcome = |reply: String, stopped_early: bool| TurnOutcome {
            turn_id: req.turn_id,
            thread_id,
            message_id: 1,
            reply,
            engine_id: "fake".into(),
            model: "fake".into(),
            stopped_early,
        };
        let result = match act {
            Act::Say(text) => Ok(outcome(text, false)),
            Act::Early(text) => Ok(outcome(text, true)),
            Act::Fail(why) => Err(TurnError::Failed(why)),
            Act::Hang => {
                let _ = cancel.wait_for(|stop| *stop).await;
                Err(TurnError::Stopped)
            }
        };
        self.working.lock().unwrap().remove(&thread_id);
        result
    }
}
