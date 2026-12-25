//! Triggers that start their bot. What comes from outside is fenced as information.
//!
//! A trigger never starts itself: what happens in a trigger's own chat starts nothing, a trigger
//! whose run is at work is not started by an event, and one that events start too often is paused.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use crew_port::{AppEvent, ArrivalsPort, ArrivedMail, CrewLinks, JobRun, JobRunPort, JobStart, News, NewsKind, fence, one_line};
use serde_json::{Value, json};
use sql_ledger::{LedgerError, SqlLedger};
use turn_port::TurnOrigin;
use uuid::Uuid;

use crate::trigger_store::{Trigger, TriggerKind, TriggerStore};

/// What a bot is shown of what came from outside.
const SHOWN: usize = 20_000;
/// How many emails one run is shown.
const MAIL_PER_RUN: usize = 10;
/// The most a sender may send. The host stops reading there.
pub(crate) const BODY_MAX: usize = 256 * 1024;
/// Calls to one address in a minute.
const PER_MINUTE: usize = 30;
/// Calls with keys that do not exist, in a minute, from all senders.
const WRONG_PER_MINUTE: usize = 60;
/// Starts by events in an hour. More is a loop that found another way round.
const EVENTS_HOURLY: usize = 20;
/// These come from the machinery itself, many times in each turn, or from what triggers do.
const QUIET: [&str; 9] = ["turn.event", "queue.", "trigger.", "job.", "schedule.", "scheduled_message.", "inbox.", "channel.changed", "handoff.back"];

/// A call to `/hooks/{key}`.
pub struct HookCall<'a> {
    pub key: &'a str,
    pub content_type: &'a str,
    /// The sender's own name for what happened, such as GitHub's `push`.
    pub event: Option<&'a str>,
    pub body: &'a [u8],
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HookRefusal {
    /// No such address. A wrong key gets this too: there is nothing to learn by guessing.
    NotHere,
    Paused,
    TooMany,
    TooBig,
    CannotStart(String),
}

pub(crate) struct Inner {
    pub(crate) store: TriggerStore,
    pub(crate) links: CrewLinks,
    pub(crate) jobs: Arc<dyn JobRunPort>,
    recent: Mutex<HashMap<String, VecDeque<Instant>>>,
}

#[derive(Clone)]
pub struct Triggers {
    pub(crate) inner: Arc<Inner>,
}

fn new_key() -> String {
    format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple())
}

fn topic_matches(pattern: &str, topic: &str) -> bool {
    pattern == "*"
        || pattern == topic
        || pattern.strip_suffix(".*").is_some_and(|p| topic.strip_prefix(p).is_some_and(|rest| rest.starts_with('.') && rest.len() > 1))
}

/// The chats that an event is about, however deep in it.
fn chats_in(payload: &Value, found: &mut Vec<Uuid>) {
    match payload {
        Value::Object(map) => {
            for (key, value) in map {
                if key.ends_with("thread_id") || key == "from_thread" {
                    found.extend(value.as_str().and_then(|s| Uuid::parse_str(s).ok()));
                }
                chats_in(value, found);
            }
        }
        Value::Array(list) => list.iter().for_each(|v| chats_in(v, found)),
        _ => {}
    }
}

impl Triggers {
    pub const BODY_MAX: usize = BODY_MAX;

    pub fn new(ledger: Arc<Mutex<SqlLedger>>, links: CrewLinks, jobs: Arc<dyn JobRunPort>) -> Result<Self, LedgerError> {
        Ok(Self { inner: Arc::new(Inner { store: TriggerStore::new(ledger)?, links, jobs, recent: Mutex::default() }) })
    }

    pub fn list(&self) -> Vec<Trigger> {
        self.inner.store.list()
    }

    pub fn get(&self, id: Uuid) -> Option<Trigger> {
        self.inner.store.get(id)
    }

    /// As the page lists it. The old names of two fields stay beside the new ones.
    pub fn shown(&self, t: &Trigger) -> Value {
        let mut out = json!(t);
        out["prompt_template"] = json!(t.prompt_template);
        out["thread_id"] = json!(self.inner.jobs.chat_of(t.id));
        out["last_run"] = json!(self.inner.jobs.runs(t.id, 1).pop());
        out
    }

    pub fn runs(&self, id: Uuid) -> Vec<JobRun> {
        self.inner.jobs.runs(id, 50)
    }

    pub(crate) fn changed(&self, t: &Trigger) {
        self.inner.links.events.publish("trigger.changed", json!({ "trigger": self.shown(t) }));
    }

    /// `{kind?, name, bot_id, prompt, on_event_topic?, payload_contains?, filter?, cooldown_seconds?}`.
    /// For a webhook, the second answer is its key. It is shown this once.
    pub fn create(&self, body: &Value, by: &str) -> Result<(Trigger, Option<String>), String> {
        let kind = match &body["kind"] {
            Value::Null => TriggerKind::Event,
            kind => serde_json::from_value(kind.clone()).map_err(|_| "A trigger is an event, a webhook, an email or an app event.".to_string())?,
        };
        let t = self.fill(TriggerStore::blank(kind, by), body)?;
        self.inner.store.save(&t)?;
        let key = match kind {
            TriggerKind::Webhook => Some(self.new_key(t.id)?),
            _ => None,
        };
        let t = self.get(t.id).ok_or("Catbot could not save it.")?;
        self.changed(&t);
        Ok((t, key))
    }

    pub fn update(&self, id: Uuid, body: &Value) -> Result<Trigger, String> {
        let mut t = self.get(id).ok_or("There is no such trigger.")?;
        t.problem = None;
        let t = self.fill(t, body)?;
        self.inner.store.save(&t)?;
        self.inner.links.news.settle(&format!("job:{id}"));
        self.changed(&t);
        Ok(t)
    }

    fn fill(&self, mut t: Trigger, body: &Value) -> Result<Trigger, String> {
        let word = |key: &str| body[key].as_str().map(str::trim);
        if let Some(name) = word("name") {
            t.name = one_line(name);
        }
        if let Some(prompt) = word("prompt").or(word("prompt_template")) {
            t.prompt_template = prompt.into();
        }
        if let Some(bot) = word("bot_id") {
            t.bot_id = bot.into();
        }
        if let Some(topic) = word("on_event_topic") {
            t.on_event_topic = topic.into();
        }
        if let Some(needle) = word("payload_contains") {
            t.payload_contains = Some(needle.to_string()).filter(|n| !n.is_empty());
        }
        if body["filter"].is_object() {
            t.filter = body["filter"].clone();
        }
        if let Some(on) = body["enabled"].as_bool() {
            t.enabled = on;
        }
        if let Some(secs) = body["cooldown_seconds"].as_i64() {
            if !(0..=31 * 86_400).contains(&secs) {
                return Err("The pause between two starts is 0 seconds to 31 days.".into());
            }
            t.cooldown_seconds = secs;
        }
        if t.name.is_empty() || t.name.chars().count() > 80 {
            return Err("Give it a name of 1 to 80 characters.".into());
        }
        if t.prompt_template.is_empty() || t.prompt_template.len() > 20_000 {
            return Err("Say what the bot should do, in at most 20,000 characters.".into());
        }
        if self.inner.links.crew.bot(&t.bot_id).is_none() {
            return Err("Choose one of your bots.".into());
        }
        if t.kind == TriggerKind::Event {
            if t.on_event_topic.is_empty() {
                return Err("Say which event starts it.".into());
            }
            if QUIET.iter().any(|q| t.on_event_topic.starts_with(q)) {
                return Err("That event cannot start a trigger: it would start itself again.".into());
            }
        }
        if t.kind == TriggerKind::App && (t.filter["app"].as_str().is_none() || t.filter["event"].as_str().is_none()) {
            return Err("Say which app and which event.".into());
        }
        Ok(t)
    }

    /// A new address for a webhook. The old one stops working.
    pub fn new_key(&self, id: Uuid) -> Result<String, String> {
        self.get(id).filter(|t| t.kind == TriggerKind::Webhook).ok_or("There is no such webhook.")?;
        let key = new_key();
        self.inner.store.set_key(id, &key)?;
        Ok(key)
    }

    /// Its chat stays.
    pub fn delete(&self, id: Uuid) -> bool {
        let gone = self.inner.store.delete(id);
        if gone {
            self.inner.jobs.forget(id);
            self.inner.links.events.publish("trigger.changed", json!({ "deleted": id }));
        }
        gone
    }

    pub fn run_now(&self, id: Uuid) -> Result<JobRun, String> {
        let t = self.get(id).ok_or("There is no such trigger.")?;
        self.start(&t, "manual", "run by hand", &t.prompt_template)
    }

    fn start(&self, t: &Trigger, source: &str, how: &str, text: &str) -> Result<JobRun, String> {
        let started = self.inner.jobs.start(JobStart {
            job_id: t.id,
            kind: "trigger".into(),
            name: t.name.clone(),
            bot_id: t.bot_id.clone(),
            text: format!("Trigger \"{}\" ({how}):\n\n{text}", t.name),
            source: source.into(),
            scheduled_for: None,
            origin: TurnOrigin::Trigger { trigger_id: t.id },
            thread_id: None,
        });
        if let Err(why) = &started {
            self.trouble(t, true, why);
        }
        if let Some(t) = self.get(t.id) {
            self.changed(&t);
        }
        started
    }

    fn trouble(&self, t: &Trigger, enabled: bool, why: &str) {
        self.inner.store.trouble(t.id, enabled, Some(why));
        self.inner.links.news.tell(News {
            kind: NewsKind::NeedsFixing,
            title: format!("{} needs a look", t.name),
            body: why.into(),
            bot_id: Some(t.bot_id.clone()),
            thread_id: self.inner.jobs.chat_of(t.id),
            key: Some(format!("job:{}", t.id)),
        });
    }

    /// Whether one more fits.
    fn room(&self, what: &str, most: usize, within: Duration) -> bool {
        let mut recent = self.inner.recent.lock().unwrap();
        let now = Instant::now();
        // An hour is the longest that anything here is counted.
        recent.retain(|_, q| q.back().is_some_and(|at| now.duration_since(*at) < Duration::from_secs(3600)));
        let calls = recent.entry(what.into()).or_default();
        while calls.front().is_some_and(|at| now.duration_since(*at) > within) {
            calls.pop_front();
        }
        if calls.len() >= most {
            return false;
        }
        calls.push_back(now);
        true
    }

    /// Another app called an address.
    pub fn hook(&self, call: HookCall<'_>) -> Result<JobRun, HookRefusal> {
        let minute = Duration::from_secs(60);
        let Some(t) = self.inner.store.by_key(call.key) else {
            return Err(if self.room("wrong", WRONG_PER_MINUTE, minute) { HookRefusal::NotHere } else { HookRefusal::TooMany });
        };
        if !t.enabled {
            return Err(HookRefusal::Paused);
        }
        if call.body.len() > BODY_MAX {
            return Err(HookRefusal::TooBig);
        }
        if !self.room(&format!("hook:{}", t.id), PER_MINUTE, minute) {
            return Err(HookRefusal::TooMany);
        }
        let sent = match serde_json::from_slice::<Value>(call.body) {
            Ok(v) => serde_json::to_string_pretty(&v).unwrap_or_default(),
            Err(_) => String::from_utf8_lossy(call.body).into_owned(),
        };
        let mut about = String::new();
        if let Some(event) = call.event {
            about.push_str(&format!("Event: {event}\n"));
        }
        if !call.content_type.is_empty() {
            about.push_str(&format!("Content-Type: {}\n", call.content_type));
        }
        let extra = if sent.trim().is_empty() && about.is_empty() { "(It sent nothing with it.)".into() } else { fence("What was sent", &format!("{about}\n{sent}"), SHOWN) };
        self.inner.store.fire(&t, Utc::now());
        self.start(&t, "webhook", "its address was called", &format!("{}\n\n{extra}", t.prompt_template)).map_err(HookRefusal::CannotStart)
    }

    /// Something happened in Catbot. Answers the runs that it started.
    pub fn event(&self, topic: &str, payload: &Value) -> Vec<JobRun> {
        self.event_at(topic, payload, Utc::now())
    }

    pub fn event_at(&self, topic: &str, payload: &Value, now: DateTime<Utc>) -> Vec<JobRun> {
        if QUIET.iter().any(|q| topic.starts_with(q)) || !self.inner.links.turns.ready() {
            return Vec::new();
        }
        let hits: Vec<Trigger> = self.inner.store.on(TriggerKind::Event).into_iter().filter(|t| topic_matches(&t.on_event_topic, topic)).collect();
        if hits.is_empty() {
            return Vec::new();
        }
        let mut chats = Vec::new();
        chats_in(payload, &mut chats);
        if chats.iter().any(|c| self.inner.jobs.owns_chat("trigger", *c)) {
            return Vec::new();
        }
        let text = payload.to_string();
        let mut started = Vec::new();
        for t in hits {
            if t.payload_contains.as_ref().is_some_and(|n| !text.contains(n)) || self.inner.jobs.active(t.id) {
                continue;
            }
            if !self.inner.store.fire(&t, now) {
                continue;
            }
            if !self.room(&format!("event:{}", t.id), EVENTS_HOURLY, Duration::from_secs(3600)) {
                self.trouble(&t, false, &format!("Events started this more than {EVENTS_HOURLY} times in an hour, so it is paused. Make its event narrower, then turn it on."));
                if let Some(t) = self.get(t.id) {
                    self.changed(&t);
                }
                continue;
            }
            let data = fence("What happened", &text, SHOWN);
            let words = t.prompt_template.replace("{topic}", topic);
            let words = if words.contains("{payload}") { words.replace("{payload}", &data) } else { format!("{words}\n\n{data}") };
            started.extend(self.start(&t, "event", topic, &words));
        }
        started
    }

    /// Whether what a trigger watches for is in the words that came.
    fn has(filter: &Value, key: &str, words: &str) -> bool {
        filter[key].as_str().map(str::trim).filter(|f| !f.is_empty()).is_none_or(|f| words.to_lowercase().contains(&f.to_lowercase()))
    }
}

impl ArrivalsPort for Triggers {
    fn mail_arrived(&self, mails: &[ArrivedMail]) -> usize {
        let mut started = 0;
        for t in self.inner.store.on(TriggerKind::Email) {
            let folder = t.filter["folder"].as_str().filter(|f| !f.is_empty()).unwrap_or("INBOX");
            let fits = |m: &&ArrivedMail| folder.eq_ignore_ascii_case(&m.folder) && Self::has(&t.filter, "from", &m.from) && Self::has(&t.filter, "subject", &m.subject);
            let found: Vec<&ArrivedMail> = mails.iter().filter(fits).collect();
            if found.is_empty() {
                continue;
            }
            // Mail from a mailbox that isn't this bot's is not for it.
            let mine: Vec<&ArrivedMail> = found.into_iter().filter(|m| m.allowed_bots.contains(&t.bot_id)).collect();
            if mine.is_empty() {
                self.trouble(&t, true, "Its bot may not use the mailbox. Allow it in the email settings.");
                continue;
            }
            if !self.inner.store.fire(&t, Utc::now()) {
                continue;
            }
            let mut text = t.prompt_template.clone();
            // Newest first, for as many as fit.
            for m in mine.iter().rev().take(MAIL_PER_RUN) {
                let words = format!("From: {}\nSubject: {}\n\n{}", m.from, m.subject, m.text);
                text.push_str(&format!("\n\n{}", fence("This email", &words, SHOWN / MAIL_PER_RUN.min(mine.len()))));
            }
            if mine.len() > MAIL_PER_RUN {
                text.push_str(&format!("\n\nAnd {} more; mail_search finds them.", mine.len() - MAIL_PER_RUN));
            }
            let what = if mine.len() == 1 { "an email arrived".to_string() } else { format!("{} emails arrived", mine.len()) };
            started += usize::from(self.start(&t, "email", &what, &text).is_ok());
        }
        started
    }

    fn app_event(&self, event: &AppEvent) -> usize {
        let mut started = 0;
        for t in self.inner.store.on(TriggerKind::App) {
            let same = |key: &str, value: &str| t.filter[key].as_str().is_some_and(|f| f.eq_ignore_ascii_case(value));
            if !same("app", &event.app) || !same("event", &event.event) {
                continue;
            }
            if !event.allowed_bots.contains(&t.bot_id) {
                self.trouble(&t, true, "Its bot may not use that app. Allow it in the app's settings.");
                continue;
            }
            if !self.inner.store.fire(&t, Utc::now()) {
                continue;
            }
            let words = serde_json::to_string_pretty(&event.data).unwrap_or_default();
            let text = format!("{}\n\n{}", t.prompt_template, fence(&format!("The event {}", event.event), &words, SHOWN));
            started += usize::from(self.start(&t, "app", &format!("{} sent an event", event.app), &text).is_ok());
        }
        started
    }
}
