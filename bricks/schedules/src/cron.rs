//! Cron lines: minute, hour, day of the month, month, day of the week.

/// The values that each field allows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cron {
    pub minutes: Vec<u32>,
    pub hours: Vec<u32>,
    pub days: Vec<u32>,
    pub months: Vec<u32>,
    /// 0 is Sunday.
    pub weekdays: Vec<u32>,
    any_day: bool,
    any_weekday: bool,
}

const MONTHS: [&str; 12] = ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"];
const DAYS: [&str; 7] = ["sun", "mon", "tue", "wed", "thu", "fri", "sat"];

fn value(text: &str, names: &[&str], first: u32) -> Option<u32> {
    text.parse().ok().or_else(|| names.iter().position(|n| text.eq_ignore_ascii_case(n)).map(|i| i as u32 + first))
}

fn field(text: &str, low: u32, high: u32, names: &[&str]) -> Result<Vec<u32>, String> {
    let wrong = || format!("\"{text}\" is not right in a cron line.");
    let mut out = Vec::new();
    for part in text.split(',') {
        let (range, step) = match part.split_once('/') {
            Some((range, step)) => (range, step.parse::<u32>().ok().filter(|s| *s > 0).ok_or_else(wrong)?),
            None => (part, 1),
        };
        let (from, to) = if range == "*" {
            (low, high)
        } else if let Some((a, b)) = range.split_once('-') {
            (value(a, names, low).ok_or_else(wrong)?, value(b, names, low).ok_or_else(wrong)?)
        } else {
            let one = value(range, names, low).ok_or_else(wrong)?;
            // "5/15" counts on from 5.
            (one, if part.contains('/') { high } else { one })
        };
        if from < low || to > high || from > to {
            return Err(wrong());
        }
        out.extend((from..=to).step_by(step as usize));
    }
    out.sort_unstable();
    out.dedup();
    Ok(out)
}

impl Cron {
    pub fn parse(line: &str) -> Result<Self, String> {
        let line = match line.trim() {
            "@hourly" => "0 * * * *",
            "@daily" | "@midnight" => "0 0 * * *",
            "@weekly" => "0 0 * * 0",
            "@monthly" => "0 0 1 * *",
            other => other,
        };
        let parts: Vec<&str> = line.split_whitespace().collect();
        let [minute, hour, day, month, weekday] = parts[..] else {
            return Err("A cron line has five parts: minute, hour, day, month, day of the week.".into());
        };
        // 7 is Sunday too.
        let mut weekdays: Vec<u32> = field(weekday, 0, 7, &DAYS)?.into_iter().map(|d| d % 7).collect();
        weekdays.sort_unstable();
        weekdays.dedup();
        Ok(Self {
            minutes: field(minute, 0, 59, &[])?,
            hours: field(hour, 0, 23, &[])?,
            days: field(day, 1, 31, &[])?,
            months: field(month, 1, 12, &MONTHS)?,
            weekdays,
            any_day: day.starts_with('*'),
            any_weekday: weekday.starts_with('*'),
        })
    }

    /// With both a day and a day of the week given, either one is enough. That is cron's rule.
    pub fn on_day(&self, month: u32, day: u32, weekday: u32) -> bool {
        let (d, w) = (self.days.contains(&day), self.weekdays.contains(&weekday));
        self.months.contains(&month) && if self.any_day || self.any_weekday { d && w } else { d || w }
    }

    pub fn every_hour(&self) -> bool {
        self.hours.len() == 24
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_are_read_as_cron_reads_them() {
        let c = Cron::parse("*/20 9-17/4 1,15 jan-mar mon,7").unwrap();
        assert_eq!((c.minutes, c.hours, c.days, c.months, c.weekdays), (vec![0, 20, 40], vec![9, 13, 17], vec![1, 15], vec![1, 2, 3], vec![0, 1]));
        let either = Cron::parse("0 9 13 * fri").unwrap();
        assert!(either.on_day(5, 13, 2) && either.on_day(5, 1, 5) && !either.on_day(5, 2, 2));
        for bad in ["* * * *", "60 * * * *", "* * 0 * *", "5-1 * * * *", "*/0 * * * *", "a * * * *", ""] {
            assert!(Cron::parse(bad).is_err(), "{bad}");
        }
    }
}
