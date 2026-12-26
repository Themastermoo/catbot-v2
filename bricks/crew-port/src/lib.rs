//! Contracts that the teamwork and automation bricks share with their host. Types, traits and small
//! text helpers: no storage, no HTTP, no AI.

use std::sync::{Arc, RwLock};

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use turn_port::{TurnError, TurnObserver, TurnOrigin, TurnOutcome, TurnRequest, TurnRunnerPort};
use uuid::Uuid;

mod words;
pub use words::{clip, fence, named, one_line, outside_code, responders, short};

#[cfg(feature = "stand-in")]
pub mod stand_in;

pub const BOTS_CONTRACT: &str = "crew.bots/v1";
pub const CHATS_CONTRACT: &str = "crew.chats/v1";
pub const STEER_CONTRACT: &str = "crew.steer/v1";
pub const NEWS_CONTRACT: &str = "crew.news/v1";
pub const EVENTS_CONTRACT: &str = "crew.events/v1";
pub const JOB_CONTRACT: &str = "job.run/v1";
pub const ARRIVALS_CONTRACT: &str = "crew.arrivals/v1";
pub const CHANNEL_SAY_CONTRACT: &str = "channel.say/v1";

/// A bot, as its teammates know it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BotCard {
    pub id: String,
    pub name: String,
    /// The start of what it is for.
    pub about: String,
    /// Archived bots take no work.
    #[serde(default)]
    pub archived: bool,
    #[serde(default)]
    pub is_chief: bool,
    /// Its answers get another look before they are done.
    #[serde(default)]
    pub review: bool,
}

/// A team (V1: a department) and the bots in it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TeamCard {
    pub id: String,
    pub name: String,
    pub lead: Option<String>,
    pub members: Vec<String>,
}

pub trait CrewPort: Send + Sync {
    fn bots(&self) -> Vec<BotCard>;
    /// An error when they can't be read: that is not the same as none.
    fn teams(&self) -> Result<Vec<TeamCard>, String> {
        Ok(Vec::new())
    }
    fn bot(&self, id: &str) -> Option<BotCard> {
        self.bots().into_iter().find(|b| b.id == id)
    }
    /// By id or by name, as a bot writes it.
    fn find(&self, id_or_name: &str) -> Option<BotCard> {
        let wanted = id_or_name.trim().trim_start_matches('@');
        let bots = self.bots();
        bots.iter()
            .find(|b| b.id == wanted)
            .or_else(|| bots.iter().find(|b| b.name.eq_ignore_ascii_case(wanted)))
            .cloned()
    }
    fn name_of(&self, id: &str) -> String {
        self.bot(id).map(|b| b.name).unwrap_or_else(|| id.to_string())
    }
}

/// Chats, as far as these bricks need them.
pub trait ChatDeskPort: Send + Sync {
    /// A new chat of this bot's.
    fn open_chat(&self, bot_id: &str, title: &str) -> Result<Uuid, String>;
    /// The chat the bot opens to.
    fn main_chat(&self, bot_id: &str) -> Result<Uuid, String>;
    /// One line in a chat that nobody said: "Scout asked Kiwi." `detail` tells the page what it is
    /// about, such as `{ "handoff_id", "thread_id" }`.
    fn note(&self, thread_id: Uuid, text: &str, detail: &Value);
    fn exists(&self, thread_id: Uuid) -> bool;
    /// Whether a turn runs there now.
    fn busy(&self, thread_id: Uuid) -> bool;
    /// Whether the bot works in any chat now.
    fn bot_busy(&self, bot_id: &str) -> bool;
    fn archive(&self, thread_id: Uuid);
}

/// Puts words into a turn that runs. False: it cannot be steered now.
#[async_trait]
pub trait SteerPort: Send + Sync {
    async fn steer(&self, turn_id: Uuid, text: &str) -> bool;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NewsKind {
    Question,
    News,
    NeedsFixing,
    Review,
}

/// Something for the person's Inbox.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct News {
    pub kind: NewsKind,
    pub title: String,
    pub body: String,
    pub bot_id: Option<String>,
    pub thread_id: Option<Uuid>,
    /// What it is about. A new item replaces the open one with the same key, and `settle` ends it.
    pub key: Option<String>,
}

pub trait NewsPort: Send + Sync {
    fn tell(&self, news: News);
    /// Answered, or well again: the item with this key goes.
    fn settle(&self, key: &str);
}

/// For a host without an Inbox.
pub struct NoNews;
impl NewsPort for NoNews {
    fn tell(&self, _news: News) {}
    fn settle(&self, _key: &str) {}
}

/// Tells the open pages. Never put a secret in it.
pub trait EventPort: Send + Sync {
    fn publish(&self, topic: &str, payload: Value);
}

/// A saved job (a schedule, a trigger, the daily brief) to run in a chat of its own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobStart {
    pub job_id: Uuid,
    /// "schedule", "trigger" or "chief".
    pub kind: String,
    pub name: String,
    pub bot_id: String,
    pub text: String,
    /// What started it: "schedule", "manual", "webhook", "event", "email", "app".
    pub source: String,
    /// When it was due (RFC 3339), if it had a time.
    pub scheduled_for: Option<String>,
    pub origin: TurnOrigin,
    /// None: the job's own chat, made at its first run.
    pub thread_id: Option<Uuid>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobState {
    /// For the last run of the same job to end.
    Waiting,
    Working,
    Done,
    Failed,
    /// One already waited.
    Skipped,
    Stopped,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobRun {
    pub run_id: Uuid,
    pub job_id: Uuid,
    pub state: JobState,
    pub source: String,
    pub scheduled_for: Option<String>,
    pub started_at: String,
    pub finished_at: Option<String>,
    pub thread_id: Option<Uuid>,
    /// The start of the reply.
    pub output: Option<String>,
    pub error: Option<String>,
}

pub trait JobRunPort: Send + Sync {
    /// Starts it, or lets it wait for the job's last run. Answers at once.
    fn start(&self, job: JobStart) -> Result<JobRun, String>;
    /// Newest first.
    fn runs(&self, job_id: Uuid, limit: usize) -> Vec<JobRun>;
    fn stop(&self, job_id: Uuid) -> bool;
    /// Whether this chat belongs to a job of this kind.
    fn owns_chat(&self, kind: &str, thread_id: Uuid) -> bool;
    /// The job's own chat, once it has one.
    fn chat_of(&self, job_id: Uuid) -> Option<Uuid>;
    /// Whether a run of this job works or waits.
    fn active(&self, job_id: Uuid) -> bool;
    /// The job was deleted: its runs stop and its list goes. Its chat stays.
    fn forget(&self, job_id: Uuid);
}

/// An email that came in. `allowed_bots` are those that may use this mailbox.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArrivedMail {
    pub folder: String,
    pub from: String,
    pub subject: String,
    pub text: String,
    pub allowed_bots: Vec<String>,
}

/// Something that happened in a connected app.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AppEvent {
    /// The app's id, such as `gmail`.
    pub app: String,
    /// The event's id in that app.
    pub event: String,
    pub data: Value,
    pub allowed_bots: Vec<String>,
}

/// Where the email and app bricks hand in what arrived. Each answers how many triggers started.
pub trait ArrivalsPort: Send + Sync {
    /// All that one look found, so that a trigger starts once for it.
    fn mail_arrived(&self, mails: &[ArrivedMail]) -> usize;
    fn app_event(&self, event: &AppEvent) -> usize;
}

/// Says something in a channel for the person.
pub trait ChannelSayPort: Send + Sync {
    fn say(&self, channel_id: &str, text: &str) -> Result<(), String>;
}

/// Holds the host's turn runner. Bricks look at `ready` before they take work off a queue.
#[derive(Default)]
pub struct TurnSlot(RwLock<Option<Arc<dyn TurnRunnerPort>>>);

impl TurnSlot {
    pub fn with(runner: Arc<dyn TurnRunnerPort>) -> Self {
        Self(RwLock::new(Some(runner)))
    }
    pub fn connect(&self, runner: Arc<dyn TurnRunnerPort>) {
        *self.0.write().unwrap() = Some(runner);
    }
    pub fn ready(&self) -> bool {
        self.0.read().unwrap().is_some()
    }
}

#[async_trait]
impl TurnRunnerPort for TurnSlot {
    async fn run_turn(&self, req: TurnRequest, observer: Arc<dyn TurnObserver>) -> Result<TurnOutcome, TurnError> {
        let runner = self.0.read().unwrap().clone();
        match runner {
            Some(runner) => runner.run_turn(req, observer).await,
            None => Err(TurnError::Failed("Chat is not ready yet. Try again in a moment.".into())),
        }
    }
}

/// What the host gives to each of these bricks.
#[derive(Clone)]
pub struct CrewLinks {
    pub crew: Arc<dyn CrewPort>,
    pub desk: Arc<dyn ChatDeskPort>,
    pub news: Arc<dyn NewsPort>,
    pub events: Arc<dyn EventPort>,
    pub turns: Arc<TurnSlot>,
}
