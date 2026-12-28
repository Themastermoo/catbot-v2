//! The watch and the daily brief.

use chrono::{DateTime, Datelike, Duration, SecondsFormat, Timelike, Utc};
use chrono_tz::Tz;
use crew_port::{JobRun, JobStart, short};
use rusqlite::params;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use turn_port::{ApprovalAsk, TurnOrigin};
use uuid::Uuid;

use crate::Chief;

const LOOK_EVERY_MIN: i64 = 30;
/// How long a question waits before the Chief hears of it.
const WAITING_MIN: i64 = 30;
const LOG_DAYS: i64 = 14;
/// These two jobs exist once each.
const WATCH_JOB: Uuid = Uuid::from_u128(0x0c41_ef00_0000_4000_8000_0000_0000_0001);
const BRIEF_JOB: Uuid = Uuid::from_u128(0x0c41_ef00_0000_4000_8000_0000_0000_0002);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// The Chief hears when something goes wrong.
    pub watch: bool,
    pub brief: Brief,
    pub time_zone: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Brief {
    pub on: bool,
    /// "HH:MM"
    pub time: String,
    /// 1 is Monday, 7 is Sunday.
    pub days: Vec<u32>,
}

impl Default for Brief {
    fn default() -> Self {
        Self { on: true, time: "08:00".into(), days: vec![1, 2, 3, 4, 5] }
    }
}

impl Default for Settings {
    fn default() -> Self {
        let home = iana_time_zone::get_timezone().ok().filter(|z| z.parse::<Tz>().is_ok());
        Self { watch: true, brief: Brief::default(), time_zone: home.unwrap_or_else(|| "UTC".into()) }
    }
}

/// What was looked at, and when the last brief went out.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct Seen {
    log: i64,
    looked_at: Option<DateTime<Utc>>,
    briefed_at: Option<DateTime<Utc>>,
    /// The day, in the person's time zone.
    briefed_on: Option<String>,
}

pub(crate) struct Waiting {
    bot_id: String,
    summary: String,
    since: DateTime<Utc>,
    told: bool,
}

struct Line {
    id: i64,
    at: DateTime<Utc>,
    bot_id: String,
    ok: bool,
    text: String,
}

fn stamp(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn minute(clock: &str) -> Option<u32> {
    let (h, m) = clock.trim().split_once(':')?;
    let (h, m): (u32, u32) = (h.parse().ok()?, m.parse().ok()?);
    (h < 24 && m < 60).then_some(h * 60 + m)
}

fn listed(items: Vec<String>, none: &str) -> String {
    if items.is_empty() { format!("- {none}") } else { items.iter().map(|i| format!("- {i}")).collect::<Vec<_>>().join("\n") }
}

impl Chief {
    pub fn settings(&self) -> Settings {
        self.load("settings")
    }

    /// Any of `watch`, `brief: {on, time, days}` and `time_zone`.
    pub fn set_settings(&self, body: &Value) -> Result<Settings, String> {
        let mut now = json!(self.settings());
        for (key, value) in body.as_object().into_iter().flatten() {
            match (key.as_str(), value.as_object()) {
                ("brief", Some(brief)) => brief.iter().for_each(|(k, v)| now["brief"][k] = v.clone()),
                _ => now[key] = value.clone(),
            }
        }
        let next: Settings = serde_json::from_value(now).map_err(|e| format!("Catbot cannot read that: {e}."))?;
        if minute(&next.brief.time).is_none() {
            return Err("Give the brief a time like 08:00.".into());
        }
        if next.brief.days.iter().any(|d| !(1..=7).contains(d)) {
            return Err("Days are 1 (Monday) to 7 (Sunday).".into());
        }
        if next.time_zone.parse::<Tz>().is_err() {
            return Err(format!("Catbot does not know the time zone \"{}\".", next.time_zone));
        }
        self.keep("settings", &next)?;
        self.inner.links.events.publish("chief.changed", json!({ "settings": next }));
        Ok(next)
    }

    /// The host passes on `turn.finished`. `text` is the reply, or why it failed.
    pub fn turn_finished(&self, bot_id: &str, thread_id: Option<Uuid>, ok: bool, text: &str) {
        self.log(bot_id, thread_id, ok, text, Utc::now());
    }

    fn log(&self, bot_id: &str, thread_id: Option<Uuid>, ok: bool, text: &str, at: DateTime<Utc>) {
        let guard = self.inner.ledger.lock().unwrap();
        let conn = guard.connection();
        let _ = conn.execute(
            "INSERT INTO chief_log (at, bot_id, thread_id, ok, text) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![stamp(at), bot_id, thread_id.map(|t| t.to_string()), ok, short(text, 300)],
        );
        let _ = conn.execute("DELETE FROM chief_log WHERE at < ?1", params![stamp(at - Duration::days(LOG_DAYS))]);
    }

    fn lines(&self, tail: &str, args: impl rusqlite::Params) -> Vec<Line> {
        let guard = self.inner.ledger.lock().unwrap();
        let Ok(mut stmt) = guard.connection().prepare(&format!("SELECT id, at, bot_id, ok, text FROM chief_log {tail} ORDER BY id")) else { return Vec::new() };
        let rows = stmt.query_map(args, |r| {
            let at = DateTime::parse_from_rfc3339(&r.get::<_, String>(1)?).map(|t| t.with_timezone(&Utc)).unwrap_or_default();
            Ok(Line { id: r.get(0)?, at, bot_id: r.get(2)?, ok: r.get(3)?, text: r.get(4)? })
        });
        let Ok(rows) = rows else { return Vec::new() };
        rows.flatten().collect()
    }

    pub fn ask_opened(&self, ask: &ApprovalAsk, now: DateTime<Utc>) {
        let waiting = Waiting { bot_id: ask.bot_id.clone(), summary: ask.summary.clone(), since: now, told: false };
        self.inner.waiting.lock().unwrap().insert(ask.ask_id, waiting);
    }

    pub fn ask_closed(&self, ask_id: Uuid) {
        self.inner.waiting.lock().unwrap().remove(&ask_id);
    }

    /// Call it every minute or so.
    pub fn tick(&self, now: DateTime<Utc>) {
        if self.who().is_none() || !self.inner.links.turns.ready() {
            return;
        }
        let settings = self.settings();
        let seen: Seen = self.load("seen");
        if settings.watch && seen.looked_at.is_none_or(|at| now - at >= Duration::minutes(LOOK_EVERY_MIN)) {
            self.look(now);
        }
        if self.brief_due(&settings, &self.load("seen"), now) {
            // Not twice, also when it cannot start: job-runs tells the person why.
            let mut seen: Seen = self.load("seen");
            seen.briefed_on = Some(self.day(&settings, now));
            let _ = self.keep("seen", &seen);
            // A new Catbot, where no bot has done anything yet, begins with tomorrow's.
            if seen.briefed_at.is_some() || !self.lines("WHERE id > ?1", params![0]).is_empty() {
                let _ = self.brief(now);
            }
        }
    }

    fn zone(settings: &Settings) -> Tz {
        settings.time_zone.parse().unwrap_or(chrono_tz::UTC)
    }

    fn day(&self, settings: &Settings, now: DateTime<Utc>) -> String {
        now.with_timezone(&Self::zone(settings)).format("%Y-%m-%d").to_string()
    }

    /// A computer that slept at the time gets the brief later that day.
    fn brief_due(&self, settings: &Settings, seen: &Seen, now: DateTime<Utc>) -> bool {
        let local = now.with_timezone(&Self::zone(settings));
        settings.brief.on
            && settings.brief.days.contains(&local.weekday().number_from_monday())
            && minute(&settings.brief.time).is_some_and(|at| local.hour() * 60 + local.minute() >= at)
            && seen.briefed_on.as_deref() != Some(self.day(settings, now).as_str())
    }

    /// Wakes the Chief if something went wrong since the last look. True if it did.
    pub fn look(&self, now: DateTime<Utc>) -> bool {
        let Some(chief) = self.who() else { return false };
        let mut seen: Seen = self.load("seen");
        let first = seen.looked_at.is_none();
        seen.looked_at = Some(now);
        let lines = self.lines("WHERE id > ?1", params![seen.log]);
        if let Some(last) = lines.last() {
            seen.log = last.id;
        }
        let crew = &self.inner.links.crew;
        // Its own trouble would wake it for ever. Trouble from before the first look is not news.
        let mut problems: Vec<String> = lines
            .iter()
            .filter(|l| !l.ok && l.bot_id != chief.id && !first)
            .map(|l| format!("{} could not finish: {}", crew.name_of(&l.bot_id), l.text))
            .collect();
        problems.dedup();
        let more = problems.len().saturating_sub(20);
        problems.truncate(20);
        if more > 0 {
            problems.push(format!("and {more} more"));
        }
        let mut told = Vec::new();
        for (id, w) in self.inner.waiting.lock().unwrap().iter() {
            if !w.told && w.bot_id != chief.id && now - w.since >= Duration::minutes(WAITING_MIN) {
                let name = crew.name_of(&w.bot_id);
                problems.push(format!("{name} has waited {} minutes for the person's answer: {}", (now - w.since).num_minutes(), w.summary));
                told.push(*id);
            }
        }
        let woke = !problems.is_empty() && {
            let text = format!(
                "Catbot's watch found this:\n{}\n\nFor each one: if a teammate can fix it, delegate it with a better brief, and try the same thing at most twice. If only the person can fix it (a sign-in, a key, an approval, a setting), say plainly what to do. Keep it short.",
                listed(problems, "")
            );
            match self.wake(WATCH_JOB, "Watch", &text) {
                Ok(_) => true,
                // Looked at again next time.
                Err(_) => return false,
            }
        };
        for id in told {
            if let Some(w) = self.inner.waiting.lock().unwrap().get_mut(&id) {
                w.told = true;
            }
        }
        let _ = self.keep("seen", &seen);
        woke
    }

    /// Writes a brief now.
    pub fn brief(&self, now: DateTime<Utc>) -> Result<JobRun, String> {
        let chief = self.who().ok_or("Choose a Chief of Staff first.")?;
        let settings = self.settings();
        let mut seen: Seen = self.load("seen");
        let since = seen.briefed_at.unwrap_or(now - Duration::hours(24));
        let zone = Self::zone(&settings);
        let run = self.wake(
            BRIEF_JOB,
            "Daily brief",
            &format!(
                "Daily brief from Catbot. Write the person's brief for {} from the facts below. Lead with what needs them, then what got done, then what is stuck. A few short lines, and nothing that the facts do not say.\n\nSince {}:\n\n{}",
                now.with_timezone(&zone).format("%A, %B %-d"),
                since.with_timezone(&zone).format("%A %-I:%M %p"),
                self.facts(&chief.id, since, now, zone)
            ),
        )?;
        seen.briefed_at = Some(now);
        seen.briefed_on = Some(self.day(&settings, now));
        self.keep("seen", &seen)?;
        Ok(run)
    }

    fn facts(&self, chief: &str, since: DateTime<Utc>, now: DateTime<Utc>, zone: Tz) -> String {
        let crew = &self.inner.links.crew;
        let lines = self.lines("WHERE at > ?1", params![stamp(since)]);
        let waiting = self
            .inner
            .waiting
            .lock()
            .unwrap()
            .values()
            .map(|w| format!("{} has waited {} minutes for an answer: {}", crew.name_of(&w.bot_id), (now - w.since).num_minutes(), w.summary))
            .collect();
        let mut done = Vec::new();
        for bot in crew.bots().into_iter().filter(|b| b.id != chief && !b.archived) {
            let mine: Vec<&Line> = lines.iter().filter(|l| l.ok && l.bot_id == bot.id).collect();
            if let Some(last) = mine.last() {
                done.push(format!("{}: {} answers, the last at {}: \"{}\"", bot.name, mine.len(), last.at.with_timezone(&zone).format("%-I:%M %p"), short(&last.text, 200)));
            }
        }
        let wrong = lines.iter().filter(|l| !l.ok).map(|l| format!("{}: {}", crew.name_of(&l.bot_id), l.text)).take(20).collect();
        let spend_line = self
            .inner
            .spend_reader
            .read()
            .unwrap()
            .as_ref()
            .and_then(|f| f());
        let mut out = format!(
            "Waiting for the person:\n{}\n\nWhat the bots did:\n{}\n\nWhat went wrong:\n{}",
            listed(waiting, "nothing"),
            listed(done, "nothing new"),
            listed(wrong, "nothing")
        );
        if let Some(spend) = spend_line {
            out.push_str(&format!("\n\nUsage and spending:\n- {spend}"));
        }
        out
    }

    /// Starts the Chief on something in its main chat, where the person talks with it.
    fn wake(&self, job: Uuid, name: &str, text: &str) -> Result<JobRun, String> {
        let chief = self.who().ok_or("Choose a Chief of Staff first.")?;
        self.inner.jobs.start(JobStart {
            job_id: job,
            kind: "chief".into(),
            name: name.into(),
            bot_id: chief.id.clone(),
            text: text.into(),
            source: "chief".into(),
            scheduled_for: None,
            origin: TurnOrigin::Schedule { job_id: job },
            thread_id: Some(self.inner.links.desk.main_chat(&chief.id)?),
        })
    }
}
