//! Limits: how AIs say they are at one, when it lifts, and who is at one now.

use std::collections::HashMap;
use std::sync::Mutex;

use chrono::{DateTime, Utc};
use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Held {
    pub until: DateTime<Utc>,
    /// The AI said when. Otherwise it is Catbot's guess.
    pub stated: bool,
}

/// The AIs that turned a turn away at a limit, until it lifts. Kept while Catbot runs: after a
/// restart each is simply tried again.
#[derive(Default)]
pub struct LimitBook(Mutex<HashMap<String, Held>>);

impl LimitBook {
    fn all(&self) -> std::sync::MutexGuard<'_, HashMap<String, Held>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
    pub fn hold(&self, engine_id: &str, held: Held) {
        self.all().insert(engine_id.into(), held);
    }
    /// It answered, or it was signed in again.
    pub fn lift(&self, engine_id: &str) {
        self.all().remove(engine_id);
    }
    pub fn held(&self, engine_id: &str) -> Option<Held> {
        self.all().get(engine_id).copied().filter(|h| h.until > Utc::now())
    }
    pub fn list(&self) -> Vec<(String, Held)> {
        let now = Utc::now();
        let mut held: Vec<_> = self.all().iter().filter(|(_, h)| h.until > now).map(|(id, h)| (id.clone(), *h)).collect();
        held.sort_by(|a, b| a.0.cmp(&b.0));
        held
    }
}

/// What a limit's words mean: until when, and whether they said so.
pub fn held_by(words: &str) -> Held {
    match lifts_at(words) {
        Some(until) => Held { until, stated: true },
        None => Held { until: lifts_guess(words), stated: false },
    }
}

/// "Mon 4:19 PM", by this computer's clock.
pub fn clock(t: DateTime<Utc>) -> String {
    t.with_timezone(&chrono::Local).format("%a %-I:%M %p").to_string()
}

/// Whether words say that an AI is out of usage, credit or quota, or wants Catbot to slow down.
pub fn says_limit(text: &str) -> bool {
    let lower = text.to_lowercase();
    LIMIT_WORDS.iter().chain(RATE_WORDS).any(|w| lower.contains(w))
}

/// How AIs say they're out of usage, credit or quota (Claude, Codex, the APIs, Gemini's
/// RESOURCE_EXHAUSTED, Grok's and others' own words).
const LIMIT_WORDS: &[&str] = &[
    "usage limit",
    "limit reached",
    "hit your limit",
    "out of extra usage",
    "weekly limit",
    "session limit",
    "daily limit",
    "monthly limit",
    "quota exceeded",
    "exceeded your current quota",
    "exceeded your quota",
    "insufficient_quota",
    "insufficient quota",
    "resource_exhausted",
    "resource exhausted",
    "out of credit",
    "credit balance is too low",
    "no credits",
    "spending limit",
];

/// How they say to slow down for a while.
const RATE_WORDS: &[&str] = &["rate limit", "rate-limit", "ratelimit", "too many requests", "answered 429", "status 429", "error 429", "(429)", "says to slow down", "rate_limit"];

/// When a limit lifts, if the AI didn't say: soon for a rate limit, in an hour otherwise.
pub fn lifts_guess(text: &str) -> DateTime<Utc> {
    let lower = text.to_lowercase();
    let rate_only = RATE_WORDS.iter().any(|w| lower.contains(w)) && !LIMIT_WORDS.iter().any(|w| lower.contains(w));
    Utc::now() + chrono::Duration::minutes(if rate_only { 5 } else { 60 })
}

/// When a limit message says the limit lifts, if it does: Claude's old `…|1763316000`, or its
/// words now ("5-hour limit reached ∙ resets 6pm", "resets Dec 9, 6:30pm (America/Chicago)"),
/// or another AI's ("try again in 2 hours 5 minutes", "try again at 4:19 PM").
pub fn lifts_at(text: &str) -> Option<DateTime<Utc>> {
    stated(text, Utc::now())
}

fn stated(text: &str, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
    if let Some(secs) = text.rsplit('|').next().map(str::trim).and_then(|t| t.parse::<i64>().ok()) {
        return DateTime::from_timestamp(secs, 0);
    }
    let lower = text.to_lowercase();
    for lead in ["try again in ", "resets in ", "reset in ", "available again in "] {
        if let Some(span) = lower.find(lead).and_then(|i| span(&lower[i + lead.len()..])) {
            return Some(now + span);
        }
    }
    // The clock the time is told by: the zone it names in brackets, or this computer's.
    let zone = text.split('(').skip(1).filter_map(|t| t.split(')').next()).find_map(|z| z.trim().parse::<chrono_tz::Tz>().ok());
    for lead in ["resets at ", "resets ", "reset at ", "try again at ", "try again after ", "available again at "] {
        let Some(i) = lower.find(lead) else { continue };
        let Some((date, hour, minute)) = time_of(&lower[i + lead.len()..]) else { continue };
        return match zone {
            Some(zone) => place(&zone, now, date, hour, minute),
            None => place(&chrono::Local, now, date, hour, minute),
        };
    }
    None
}

/// "2 hours 5 minutes", "3h 20m", "45 min": how long, if it says.
fn span(text: &str) -> Option<chrono::Duration> {
    let mut words = text.split(|c: char| c.is_whitespace() || c == ',').filter(|w| !w.is_empty() && *w != "and").peekable();
    let mut total = chrono::Duration::zero();
    let mut any = false;
    while let Some(word) = words.next() {
        let digits: String = word.chars().take_while(char::is_ascii_digit).collect();
        let Ok(n) = digits.parse::<i64>() else { break };
        let unit = if digits.len() < word.len() { word[digits.len()..].to_string() } else { words.next().unwrap_or("").to_string() };
        let unit = unit.trim_end_matches(['.', ';', ')']);
        let step = match unit {
            "d" | "day" | "days" => chrono::Duration::days(n),
            "h" | "hr" | "hrs" | "hour" | "hours" => chrono::Duration::hours(n),
            "m" | "min" | "mins" | "minute" | "minutes" => chrono::Duration::minutes(n),
            "s" | "sec" | "secs" | "second" | "seconds" => chrono::Duration::seconds(n),
            _ => break,
        };
        total += step;
        any = true;
    }
    any.then_some(total)
}

/// A day of the year, as (month, day).
type Day = (u32, u32);

const MONTHS: [&str; 12] = ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"];

/// "6pm", "6:30 pm", "18:00", "dec 9, 6pm", "dec 9 at 6pm": the day (month, day) if it says one,
/// and the hour and minute.
fn time_of(text: &str) -> Option<(Option<Day>, u32, u32)> {
    let mut rest = text.trim_start();
    let mut date = None;
    if let Some(month) = MONTHS.iter().position(|m| rest.starts_with(m)) {
        let after = rest.trim_start_matches(|c: char| c.is_ascii_alphabetic()).trim_start_matches('.').trim_start();
        let digits: String = after.chars().take_while(char::is_ascii_digit).collect();
        let day: u32 = digits.parse().ok()?;
        date = Some((month as u32 + 1, day));
        rest = after[digits.len()..].trim_start().trim_start_matches(',').trim_start();
        rest = rest.strip_prefix("at ").unwrap_or(rest).trim_start();
    }
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    let mut hour: u32 = digits.parse().ok()?;
    rest = &rest[digits.len()..];
    let mut minute = 0;
    let mut told = false;
    if let Some(after) = rest.strip_prefix(':') {
        let digits: String = after.chars().take_while(char::is_ascii_digit).collect();
        if digits.len() != 2 {
            return None;
        }
        minute = digits.parse().ok()?;
        rest = &after[2..];
        told = true;
    }
    let rest = rest.trim_start();
    if rest.starts_with("am") || rest.starts_with("a.m") {
        hour %= 12;
        told = true;
    } else if rest.starts_with("pm") || rest.starts_with("p.m") {
        hour = hour % 12 + 12;
        told = true;
    }
    // A bare number ("resets 5 …") isn't a time.
    (told && hour < 24 && minute < 60).then_some((date, hour, minute))
}

/// That time by `zone`'s clock: on the day given (this year, or next if it's long gone), or else
/// the next time it comes round.
fn place<Z: chrono::TimeZone>(zone: &Z, now: DateTime<Utc>, date: Option<Day>, hour: u32, minute: u32) -> Option<DateTime<Utc>> {
    use chrono::Datelike;
    let today = now.with_timezone(zone).date_naive();
    let at = |day: chrono::NaiveDate| zone.from_local_datetime(&day.and_hms_opt(hour, minute, 0)?).earliest().map(|t| t.with_timezone(&Utc));
    match date {
        Some((month, day)) => {
            let this_year = at(chrono::NaiveDate::from_ymd_opt(today.year(), month, day)?)?;
            if this_year < now - chrono::Duration::days(1) { at(chrono::NaiveDate::from_ymd_opt(today.year() + 1, month, day)?) } else { Some(this_year) }
        }
        None => {
            let first = at(today)?;
            if first > now { Some(first) } else { at(today.succ_opt()?) }
        }
    }
}

/// A limit as Settings shows it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct LimitLine {
    pub engine: String,
    pub name: String,
    pub used_percent: f64,
    pub resets_at: Option<DateTime<Utc>>,
}

impl crate::EngineHub {
    /// The AIs at a limit now, and how much of the ChatGPT plan is used, as Codex says it.
    pub async fn limit_lines(&self) -> Vec<LimitLine> {
        let name = |id: &str| crate::catalogue::find(id).map(|e| e.name).unwrap_or_default().to_string();
        let mut lines: Vec<LimitLine> = self
            .limits
            .list()
            .into_iter()
            .map(|(id, held)| LimitLine { name: name(&id), engine: id, used_percent: 100.0, resets_at: held.stated.then_some(held.until) })
            .collect();
        for window in self.codex_windows().await {
            lines.push(LimitLine { engine: engine_codex::CODEX.into(), name: format!("Codex: {}", window.label.to_lowercase()), used_percent: window.used_percent, resets_at: window.resets_at });
        }
        lines
    }

    /// Asked of Codex at most every five minutes: each time starts the program.
    async fn codex_windows(&self) -> Vec<engine_codex::PlanWindow> {
        let homes = &self.parts.homes;
        let Some(program) = crate::catalogue::find(engine_codex::CODEX).ok().and_then(|e| self.program_of(e)).filter(|_| engine_codex::signed_in(homes)) else { return Vec::new() };
        let mut kept = self.windows.lock().await;
        if let Some((_, windows)) = kept.as_ref().filter(|(at, _)| at.elapsed() < std::time::Duration::from_secs(300)) {
            return windows.clone();
        }
        let windows = engine_codex::plan_windows(&program, homes).await.unwrap_or_default();
        *kept = Some((std::time::Instant::now(), windows.clone()));
        windows
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limit_messages_are_recognised() {
        assert!(says_limit("Claude AI usage limit reached|1763316000"));
        assert!(says_limit("5-hour limit reached ∙ resets 3pm"));
        assert!(!says_limit("No conversation found with session ID: x"));
        // Every AI's way of saying it: Gemini's, OpenAI's, Grok's, an API's 429.
        for said in ["Antigravity didn't finish: RESOURCE_EXHAUSTED: Quota exceeded.", "You exceeded your current quota, please check your plan", "Grok CLI didn't finish: Rate limit exceeded.", "OpenAI API says to slow down or that the account is out of credit: x"] {
            assert!(says_limit(said), "{said}");
        }
        assert!(!says_limit("The function has no limit on recursion"), "not every limit");
        let soon = lifts_guess("Rate limit exceeded") - Utc::now();
        let later = lifts_guess("Quota exceeded") - Utc::now();
        assert!(soon.num_minutes() <= 5 && later.num_minutes() >= 59);
        assert_eq!(lifts_at("Claude AI usage limit reached|1763316000").map(|t| t.timestamp()), Some(1_763_316_000));
        assert_eq!(lifts_at("5-hour limit reached"), None);
    }

    #[test]
    fn the_time_a_limit_lifts_is_read_from_its_words() {
        use chrono::TimeZone;
        let chicago: chrono_tz::Tz = "America/Chicago".parse().unwrap();
        // Mon 7 Dec 2026, 3:19 PM in Chicago.
        let now = chicago.with_ymd_and_hms(2026, 12, 7, 15, 19, 0).unwrap().with_timezone(&Utc);
        let there = |text: &str| stated(text, now).map(|t| t.with_timezone(&chicago).format("%b %-d %-I:%M %p").to_string());
        assert_eq!(there("5-hour limit reached ∙ resets 6pm (America/Chicago)").as_deref(), Some("Dec 7 6:00 PM"));
        assert_eq!(there("You've hit your limit · resets 6:30 pm (America/Chicago)").as_deref(), Some("Dec 7 6:30 PM"));
        assert_eq!(there("Weekly limit reached ∙ resets Dec 9, 6pm (America/Chicago)").as_deref(), Some("Dec 9 6:00 PM"));
        assert_eq!(there("Weekly limit reached ∙ resets Jan 2 at 9am (America/Chicago)").as_deref(), Some("Jan 2 9:00 AM"), "next year");
        assert_eq!(there("Session limit reached ∙ resets 2am (America/Chicago)").as_deref(), Some("Dec 8 2:00 AM"), "a time gone today is tomorrow's");
        assert_eq!(there("You've hit your usage limit. Try again in 2 hours 5 minutes.").as_deref(), Some("Dec 7 5:24 PM"));
        assert_eq!(there("Rate limit exceeded, try again in 45s").as_deref(), Some("Dec 7 3:19 PM"));
        assert_eq!(there("Claude AI usage limit reached|1763316000").map(|_| ()), Some(()));
        // By this computer's clock when it names none.
        let bare = stated("5-hour limit reached ∙ resets 6pm", now).unwrap().with_timezone(&chrono::Local);
        assert_eq!(bare.format("%-I:%M %p").to_string(), "6:00 PM");
        for unsaid in ["5-hour limit reached", "limit reached, resets 5 times a day", "resets soon"] {
            assert_eq!(stated(unsaid, now), None, "{unsaid}");
        }
    }
}
