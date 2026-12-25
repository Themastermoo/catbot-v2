//! When a schedule runs, in its own time zone. No storage and no clock: the caller gives the time.

use chrono::{DateTime, Datelike, Days, Duration, LocalResult, NaiveDate, NaiveDateTime, NaiveTime, TimeZone, Timelike, Utc};
use chrono_tz::Tz;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::cron::Cron;

const DAY: u32 = 24 * 60;

/// Days are 1 (Monday) to 7 (Sunday). Times are "HH:MM".
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum When {
    /// "2026-11-18T09:00", or with a zone of its own.
    Once { at: String },
    Every {
        #[serde(alias = "every_minutes")]
        minutes: u32,
        /// Counted from here. None: from when it was made.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        start: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        days: Option<Vec<u32>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        to: Option<String>,
    },
    Daily { time: String },
    Weekly { time: String, days: Vec<u32> },
    Cron {
        #[serde(alias = "cron", alias = "expression")]
        expr: String,
    },
}

/// A zone's name, such as "America/Chicago".
pub fn zone(name: &str) -> Result<Tz, String> {
    name.trim().parse().map_err(|_| format!("Catbot does not know the time zone \"{name}\"."))
}

fn minute_of(clock: &str) -> Result<u32, String> {
    let read = || {
        let (h, m) = clock.trim().split_once(':')?;
        let (h, m): (u32, u32) = (h.parse().ok()?, m.parse().ok()?);
        (h < 24 && m < 60).then_some(h * 60 + m)
    };
    read().ok_or_else(|| format!("\"{clock}\" is not a time like 09:00."))
}

/// A wall-clock time as a moment. When the clocks go back it comes twice: the first one counts.
/// When they go forward it may not come at all: the first moment after the gap counts, so that a
/// day's run is late and not lost.
fn moment(local: NaiveDateTime, zone: Tz) -> Option<DateTime<Utc>> {
    for later in 0..=24 * 60 {
        match zone.from_local_datetime(&(local + Duration::minutes(later))) {
            LocalResult::Single(at) | LocalResult::Ambiguous(at, _) => return Some(at.with_timezone(&Utc)),
            LocalResult::None => {}
        }
    }
    None
}

fn on(date: NaiveDate, minute: u32, zone: Tz) -> Option<DateTime<Utc>> {
    moment(date.and_time(NaiveTime::from_hms_opt(minute / 60, minute % 60, 0)?), zone)
}

pub fn parse_at(text: &str, zone: Tz) -> Result<DateTime<Utc>, String> {
    let text = text.trim();
    if let Ok(at) = DateTime::parse_from_rfc3339(text) {
        return Ok(at.with_timezone(&Utc));
    }
    ["%Y-%m-%dT%H:%M", "%Y-%m-%dT%H:%M:%S", "%Y-%m-%d %H:%M"]
        .iter()
        .find_map(|f| NaiveDateTime::parse_from_str(text, f).ok())
        .and_then(|local| moment(local, zone))
        .ok_or_else(|| format!("\"{text}\" is not a time like 2026-11-18T09:00."))
}

fn check_days(days: &[u32]) -> Result<(), String> {
    if days.is_empty() || days.iter().any(|d| !(1..=7).contains(d)) {
        return Err("Choose at least one day: 1 is Monday, 7 is Sunday.".into());
    }
    Ok(())
}

impl When {
    /// Reads what a page or a bot wrote: day names are fine, and an interval counts from now.
    pub fn read(given: &Value, now: DateTime<Utc>) -> Result<Self, String> {
        let mut given = given.clone();
        if let Some(days) = given["days"].as_array() {
            const NAMES: [&str; 7] = ["mon", "tue", "wed", "thu", "fri", "sat", "sun"];
            let plain: Vec<Value> = days
                .iter()
                .map(|d| {
                    let name = d.as_str().unwrap_or_default().to_lowercase();
                    NAMES.iter().position(|n| name.starts_with(n)).map_or_else(|| d.clone(), |i| json!(i + 1))
                })
                .collect();
            given["days"] = json!(plain);
        }
        let mut when: Self = serde_json::from_value(given).map_err(|e| format!("Catbot cannot read when it should run: {e}."))?;
        if let Self::Every { start, .. } = &mut when
            && start.is_none()
        {
            *start = Some(now.to_rfc3339_opts(chrono::SecondsFormat::Secs, true));
        }
        Ok(when)
    }

    pub fn check(&self, zone: Tz) -> Result<(), String> {
        match self {
            Self::Once { at } => parse_at(at, zone).map(|_| ()),
            Self::Daily { time } => minute_of(time).map(|_| ()),
            Self::Weekly { time, days } => minute_of(time).and_then(|_| check_days(days)),
            Self::Every { minutes, start, days, from, to } => {
                if !(5..=31 * DAY).contains(minutes) {
                    return Err("Choose 5 minutes or more, and at most 31 days.".into());
                }
                if let Some(start) = start {
                    parse_at(start, zone)?;
                }
                if let Some(days) = days {
                    check_days(days)?;
                }
                match (from, to) {
                    (None, None) => Ok(()),
                    (Some(f), Some(t)) if minute_of(f)? < minute_of(t)? => Ok(()),
                    _ => Err("Give two times, the first one earlier, such as 09:00 and 17:00.".into()),
                }
            }
            Self::Cron { expr } => {
                Cron::parse(expr)?;
                // As often as "every" allows, and no more.
                let mut at = Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap();
                let mut last = None;
                for _ in 0..12 {
                    let Some(next) = self.next_after(at, zone) else { break };
                    if last.is_some_and(|l| next - l < Duration::minutes(5)) {
                        return Err("That runs more often than every 5 minutes.".into());
                    }
                    (last, at) = (Some(next), next);
                }
                last.map(|_| ()).ok_or_else(|| "That cron line never runs.".into())
            }
        }
    }

    /// The first time it runs after `after`, if it runs again.
    pub fn next_after(&self, after: DateTime<Utc>, zone: Tz) -> Option<DateTime<Utc>> {
        let today = after.with_timezone(&zone).date_naive();
        // Yesterday too: a time in a gap can move past midnight.
        let dates = |most: u64| (0..most).filter_map(move |n| today.pred_opt()?.checked_add_days(Days::new(n)));
        match self {
            Self::Once { at } => parse_at(at, zone).ok().filter(|at| *at > after),
            Self::Daily { time } => {
                let minute = minute_of(time).ok()?;
                dates(5).filter_map(|d| on(d, minute, zone)).find(|at| *at > after)
            }
            Self::Weekly { time, days } => {
                let minute = minute_of(time).ok()?;
                dates(10)
                    .filter(|d| days.contains(&d.weekday().number_from_monday()))
                    .filter_map(|d| on(d, minute, zone))
                    .find(|at| *at > after)
            }
            Self::Every { minutes, start, days, from, to } => {
                let start = start.as_deref().and_then(|s| parse_at(s, zone).ok()).unwrap_or(after);
                let step = Duration::minutes(i64::from(*minutes));
                let hours = from.as_deref().and_then(|f| minute_of(f).ok()).zip(to.as_deref().and_then(|t| minute_of(t).ok()));
                let fits = |at: &DateTime<Utc>| {
                    let local = at.with_timezone(&zone);
                    let minute = local.hour() * 60 + local.minute();
                    days.as_ref().is_none_or(|d| d.contains(&local.weekday().number_from_monday()))
                        && hours.is_none_or(|(f, t)| minute >= f && minute < t)
                };
                let mut at = start;
                if after >= start {
                    at += step * ((after - start).num_minutes() / i64::from(*minutes) + 1) as i32;
                }
                // Long enough to find the next allowed one, whatever the step.
                for _ in 0..(15 * DAY / minutes).max(60) {
                    if at > after && fits(&at) {
                        return Some(at);
                    }
                    at += step;
                }
                None
            }
            Self::Cron { expr } => {
                let cron = Cron::parse(expr).ok()?;
                let day_ok = |d: NaiveDate| cron.on_day(d.month(), d.day(), d.weekday().num_days_from_sunday());
                if cron.every_hour() {
                    // By the real hour: when the clocks go back, both of the same hour count.
                    let mut at = after.with_second(0)?.with_nanosecond(0)? + Duration::minutes(1);
                    let end = after + Duration::days(366 * 4 + 1);
                    while at < end {
                        let local = at.with_timezone(&zone);
                        if !day_ok(local.date_naive()) {
                            let next = on(local.date_naive().succ_opt()?, 0, zone)?;
                            at = if next > at { next } else { at + Duration::hours(1) };
                        } else if cron.minutes.contains(&local.minute()) {
                            return Some(at);
                        } else {
                            at += Duration::minutes(1);
                        }
                    }
                    return None;
                }
                let times: Vec<u32> = cron.hours.iter().flat_map(|h| cron.minutes.iter().map(move |m| h * 60 + m)).collect();
                // Four years and a day: 29 February comes round. Eight cover the year 2100.
                dates(366 * 8)
                    .filter(|d| day_ok(*d))
                    .flat_map(|d| times.iter().filter_map(move |minute| on(d, *minute, zone)))
                    .find(|at| *at > after)
            }
        }
    }

    /// In words: "Every weekday at 9:00 AM".
    pub fn words(&self, zone: Tz) -> String {
        let clock = |m: u32| format!("{}:{:02} {}", if (m / 60).is_multiple_of(12) { 12 } else { m / 60 % 12 }, m % 60, if m < 720 { "AM" } else { "PM" });
        let time = |t: &str| minute_of(t).map(clock).unwrap_or_else(|_| t.to_string());
        let on_days = |days: &[u32]| {
            const NAMES: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
            let mut days = days.to_vec();
            days.sort_unstable();
            days.dedup();
            match days[..] {
                [1, 2, 3, 4, 5, 6, 7] => "every day".to_string(),
                [1, 2, 3, 4, 5] => "every weekday".into(),
                [6, 7] => "on weekends".into(),
                _ => format!("on {}", days.iter().filter_map(|d| NAMES.get((*d as usize).wrapping_sub(1))).copied().collect::<Vec<_>>().join(", ")),
            }
        };
        let capital = |s: String| s[..1].to_uppercase() + &s[1..];
        match self {
            Self::Once { at } => match parse_at(at, zone) {
                Ok(at) => at.with_timezone(&zone).format("Once, %a %b %-d at %-I:%M %p").to_string(),
                Err(_) => "Once".into(),
            },
            Self::Daily { time: t } => format!("Every day at {}", time(t)),
            Self::Weekly { time: t, days } => capital(format!("{} at {}", on_days(days), time(t))),
            Self::Every { minutes, days, from, to, .. } => {
                let mut out = match *minutes {
                    60 => "Every hour".to_string(),
                    m if m % DAY == 0 && m > DAY => format!("Every {} days", m / DAY),
                    m if m % 60 == 0 => format!("Every {} hours", m / 60),
                    m => format!("Every {m} minutes"),
                };
                if let Some(days) = days {
                    out.push_str(&format!(", {}", on_days(days)));
                }
                if let (Some(f), Some(t)) = (from, to) {
                    out.push_str(&format!(", {} to {}", time(f), time(t)));
                }
                out
            }
            Self::Cron { expr } => format!("By cron: {expr}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CHICAGO: Tz = chrono_tz::America::Chicago;

    fn at(text: &str) -> DateTime<Utc> {
        parse_at(text, CHICAGO).unwrap()
    }

    /// The next runs after a local time, as local wall-clock times.
    fn runs(when: Value, after: &str, count: usize) -> Vec<String> {
        let when = When::read(&when, at(after)).unwrap();
        when.check(CHICAGO).unwrap();
        let mut now = at(after);
        (0..count)
            .map_while(|_| {
                now = when.next_after(now, CHICAGO)?;
                Some(now.with_timezone(&CHICAGO).format("%m-%d %H:%M %Z").to_string())
            })
            .collect()
    }

    #[test]
    fn a_daily_time_stays_the_same_across_both_clock_changes() {
        let daily = json!({ "kind": "daily", "time": "09:00" });
        assert_eq!(runs(daily.clone(), "2026-03-07T10:00", 2), ["03-08 09:00 CDT", "03-09 09:00 CDT"]);
        assert_eq!(runs(daily, "2026-10-31T10:00", 2), ["11-01 09:00 CST", "11-02 09:00 CST"]);
        // 24 hours apart in the week, 23 on the day that is short.
        let when = When::Daily { time: "09:00".into() };
        let one = when.next_after(at("2026-03-07T08:00"), CHICAGO).unwrap();
        assert_eq!((when.next_after(one, CHICAGO).unwrap() - one).num_hours(), 23);
    }

    #[test]
    fn a_time_that_does_not_come_runs_late_and_one_that_comes_twice_runs_once() {
        // On 2026-03-08 there is no 02:30. On 2026-11-01 there are two 01:30s.
        let early = json!({ "kind": "daily", "time": "02:30" });
        assert_eq!(runs(early, "2026-03-07T12:00", 2), ["03-08 03:00 CDT", "03-09 02:30 CDT"]);
        let twice = json!({ "kind": "cron", "expr": "30 1 * * *" });
        assert_eq!(runs(twice, "2026-10-31T12:00", 2), ["11-01 01:30 CDT", "11-02 01:30 CST"]);
        // Every hour means every real hour.
        let hourly = json!({ "kind": "cron", "expr": "0 * * * *" });
        assert_eq!(runs(hourly, "2026-11-01T00:30", 3), ["11-01 01:00 CDT", "11-01 01:00 CST", "11-01 02:00 CST"]);
    }

    #[test]
    fn weekly_interval_and_cron_keep_to_their_days_and_hours() {
        let weekly = json!({ "kind": "weekly", "time": "17:15", "days": ["mon", 5] });
        assert_eq!(runs(weekly, "2026-12-24T12:00", 3), ["12-25 17:15 CST", "12-28 17:15 CST", "01-01 17:15 CST"]);
        let every = json!({ "kind": "every", "minutes": 90, "start": "2026-12-24T09:00", "days": [4, 1], "from": "09:00", "to": "12:00" });
        assert_eq!(runs(every, "2026-12-24T09:10", 3), ["12-24 10:30 CST", "12-28 09:00 CST", "12-28 10:30 CST"]);
        let leap = json!({ "kind": "cron", "expr": "0 8 29 feb *" });
        assert_eq!(runs(leap, "2026-12-24T09:10", 1), ["02-29 08:00 CST"]);
        assert_eq!(runs(json!({ "kind": "once", "at": "2026-12-24T09:00" }), "2026-12-24T09:00", 1), Vec::<String>::new());
    }

    #[test]
    fn what_makes_no_sense_is_refused() {
        for bad in [
            json!({ "kind": "every", "minutes": 1 }),
            json!({ "kind": "weekly", "time": "9:00", "days": [] }),
            json!({ "kind": "daily", "time": "25:00" }),
            json!({ "kind": "cron", "expr": "* * * * *" }),
            json!({ "kind": "cron", "expr": "0 0 31 feb *" }),
            json!({ "kind": "once", "at": "tomorrow" }),
        ] {
            assert!(When::read(&bad, Utc::now()).unwrap().check(CHICAGO).is_err(), "{bad}");
        }
        assert!(When::read(&json!({ "kind": "sometimes" }), Utc::now()).is_err());
        assert!(zone("Mars/Base").is_err());
    }

    #[test]
    fn words_say_when() {
        let words = |w: Value| When::read(&w, Utc::now()).unwrap().words(CHICAGO);
        assert_eq!(words(json!({ "kind": "weekly", "time": "09:00", "days": [1, 2, 3, 4, 5] })), "Every weekday at 9:00 AM");
        assert_eq!(words(json!({ "kind": "daily", "time": "00:05" })), "Every day at 12:05 AM");
        assert_eq!(words(json!({ "kind": "every", "minutes": 120, "from": "09:00", "to": "17:00" })), "Every 2 hours, 9:00 AM to 5:00 PM");
    }
}
