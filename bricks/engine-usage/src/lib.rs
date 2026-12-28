//! What each bot used on each AI, by day (`engine.usage/v1`).

use std::sync::{Arc, Mutex};

use chrono::{DateTime, Days, Duration, Local, NaiveDate, Utc};
use engine_port::{EngineUsage, UsageSink};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use sql_ledger::{LedgerError, SqlLedger, SqlMigration};

pub const CONTRACT: &str = "engine.usage/v1";

pub fn migrations() -> Vec<SqlMigration> {
    vec![SqlMigration {
        block_id: "engine-usage".into(),
        revision: 1,
        description: "create engine_usage_days".into(),
        sql: "CREATE TABLE IF NOT EXISTS engine_usage_days (
                  engine_id TEXT NOT NULL,
                  bot_id TEXT NOT NULL,
                  model TEXT NOT NULL,
                  day TEXT NOT NULL,
                  turns INTEGER NOT NULL DEFAULT 0,
                  guessed_turns INTEGER NOT NULL DEFAULT 0,
                  prompt_tokens INTEGER NOT NULL DEFAULT 0,
                  cached_prompt_tokens INTEGER NOT NULL DEFAULT 0,
                  completion_tokens INTEGER NOT NULL DEFAULT 0,
                  PRIMARY KEY (engine_id, bot_id, model, day)
              );
              CREATE INDEX IF NOT EXISTS engine_usage_days_by_day ON engine_usage_days(day);"
            .into(),
    }, SqlMigration {
        block_id: "engine-usage".into(),
        revision: 2,
        description: "create engine_usage_events and engine_usage_limits for plan windows and spend limits".into(),
        sql: "CREATE TABLE IF NOT EXISTS engine_usage_events (
                  id INTEGER PRIMARY KEY AUTOINCREMENT,
                  engine_id TEXT NOT NULL,
                  bot_id TEXT NOT NULL,
                  model TEXT NOT NULL,
                  at TEXT NOT NULL,
                  prompt_tokens INTEGER NOT NULL DEFAULT 0,
                  cached_prompt_tokens INTEGER NOT NULL DEFAULT 0,
                  completion_tokens INTEGER NOT NULL DEFAULT 0
              );
              CREATE INDEX IF NOT EXISTS engine_usage_events_by_engine_at ON engine_usage_events(engine_id, at);
              CREATE TABLE IF NOT EXISTS engine_usage_limits (
                  id INTEGER PRIMARY KEY CHECK (id = 1),
                  daily_usd REAL,
                  monthly_usd REAL,
                  daily_tokens INTEGER,
                  monthly_tokens INTEGER,
                  claude_5h_token_cap INTEGER,
                  claude_7d_token_cap INTEGER
              );
              INSERT OR IGNORE INTO engine_usage_limits (id) VALUES (1);"
            .into(),
    }]
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SpendLimits {
    pub daily_usd: Option<f64>,
    pub monthly_usd: Option<f64>,
    pub daily_tokens: Option<u64>,
    pub monthly_tokens: Option<u64>,
    pub claude_5h_token_cap: Option<u64>,
    pub claude_7d_token_cap: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PlanWindowLine {
    pub engine: String,
    pub name: String,
    pub used_percent: u8,
    pub resets_at: Option<String>,
    pub used_tokens: u64,
    pub cap_tokens: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SpendStatus {
    pub today_usd: f64,
    pub month_usd: f64,
    pub today_tokens: u64,
    pub month_tokens: u64,
    pub today_turns: u64,
    pub limits: SpendLimits,
    pub warnings: Vec<String>,
}

/// Rough per-token USD estimate for API engines (local engines are always $0).
pub fn estimate_usd(engine_id: &str, prompt_tokens: u64, cached_tokens: u64, completion_tokens: u64) -> f64 {
    let uncached = prompt_tokens.saturating_sub(cached_tokens) as f64;
    let cached = cached_tokens as f64;
    let out = completion_tokens as f64;
    // (input $/1M, cached $/1M, output $/1M)
    let (in_rate, cache_rate, out_rate) = match engine_id {
        "ollama" | "local" => return 0.0,
        "anthropic" | "claude" => (3.0, 0.30, 15.0),
        "openai" | "codex" | "chatgpt" => (2.5, 0.625, 10.0),
        "gemini" => (1.25, 0.31, 5.0),
        "xai" | "grok-cli" => (3.0, 0.75, 15.0),
        "deepseek" => (0.27, 0.07, 1.10),
        _ => (2.0, 0.50, 8.0),
    };
    (uncached * in_rate + cached * cache_rate + out * out_rate) / 1_000_000.0
}

/// Totals for one bot or one AI. `prompt_tokens` counts the cached part too.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Totals {
    pub id: String,
    pub turns: u64,
    /// Turns whose AI didn't say what it used: counted from the text.
    pub guessed_turns: u64,
    pub prompt_tokens: u64,
    pub cached_prompt_tokens: u64,
    pub completion_tokens: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Summary {
    pub bots: Vec<Totals>,
    pub engines: Vec<Totals>,
}

pub struct EngineUsageBook {
    ledger: Arc<Mutex<SqlLedger>>,
}

impl EngineUsageBook {
    pub fn new(ledger: Arc<Mutex<SqlLedger>>) -> Result<Self, LedgerError> {
        ledger.lock().unwrap_or_else(|e| e.into_inner()).apply_migrations(&migrations())?;
        Ok(Self { ledger })
    }

    fn add(&self, day: NaiveDate, bot: &str, engine: &str, model: &str, used: EngineUsage) -> Result<(), LedgerError> {
        let ledger = self.ledger.lock().unwrap_or_else(|e| e.into_inner());
        ledger.connection().execute(
            "INSERT INTO engine_usage_days (engine_id, bot_id, model, day, turns, guessed_turns, prompt_tokens, cached_prompt_tokens, completion_tokens)
             VALUES (?1, ?2, ?3, ?4, 1, ?5, ?6, ?7, ?8)
             ON CONFLICT (engine_id, bot_id, model, day) DO UPDATE SET
                 turns = turns + 1,
                 guessed_turns = guessed_turns + excluded.guessed_turns,
                 prompt_tokens = prompt_tokens + excluded.prompt_tokens,
                 cached_prompt_tokens = cached_prompt_tokens + excluded.cached_prompt_tokens,
                 completion_tokens = completion_tokens + excluded.completion_tokens",
            params![engine, bot, model, day.to_string(), used.estimated, used.prompt_tokens, used.cached_prompt_tokens, used.completion_tokens],
        )?;
        let now = Utc::now();
        let _ = ledger.connection().execute(
            "INSERT INTO engine_usage_events (engine_id, bot_id, model, at, prompt_tokens, cached_prompt_tokens, completion_tokens)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![engine, bot, model, now.to_rfc3339(), used.prompt_tokens, used.cached_prompt_tokens, used.completion_tokens],
        );
        let cutoff = (now - Duration::days(8)).to_rfc3339();
        let _ = ledger.connection().execute("DELETE FROM engine_usage_events WHERE at < ?1", params![cutoff]);
        Ok(())
    }

    pub fn get_limits(&self) -> SpendLimits {
        let ledger = self.ledger.lock().unwrap_or_else(|e| e.into_inner());
        ledger
            .connection()
            .query_row(
                "SELECT daily_usd, monthly_usd, daily_tokens, monthly_tokens, claude_5h_token_cap, claude_7d_token_cap
                 FROM engine_usage_limits WHERE id = 1",
                [],
                |r| {
                    Ok(SpendLimits {
                        daily_usd: r.get::<_, Option<f64>>(0)?,
                        monthly_usd: r.get::<_, Option<f64>>(1)?,
                        daily_tokens: r.get::<_, Option<i64>>(2)?.map(|n| n.max(0) as u64),
                        monthly_tokens: r.get::<_, Option<i64>>(3)?.map(|n| n.max(0) as u64),
                        claude_5h_token_cap: r.get::<_, Option<i64>>(4)?.map(|n| n.max(0) as u64),
                        claude_7d_token_cap: r.get::<_, Option<i64>>(5)?.map(|n| n.max(0) as u64),
                    })
                },
            )
            .optional()
            .ok()
            .flatten()
            .unwrap_or_default()
    }

    pub fn set_limits(&self, limits: SpendLimits) -> Result<SpendLimits, LedgerError> {
        let ledger = self.ledger.lock().unwrap_or_else(|e| e.into_inner());
        ledger.connection().execute(
            "UPDATE engine_usage_limits
             SET daily_usd = ?1, monthly_usd = ?2, daily_tokens = ?3, monthly_tokens = ?4,
                 claude_5h_token_cap = ?5, claude_7d_token_cap = ?6
             WHERE id = 1",
            params![
                limits.daily_usd.filter(|v| *v > 0.0),
                limits.monthly_usd.filter(|v| *v > 0.0),
                limits.daily_tokens.filter(|v| *v > 0).map(|v| v as i64),
                limits.monthly_tokens.filter(|v| *v > 0).map(|v| v as i64),
                limits.claude_5h_token_cap.filter(|v| *v > 0).map(|v| v as i64),
                limits.claude_7d_token_cap.filter(|v| *v > 0).map(|v| v as i64),
            ],
        )?;
        drop(ledger);
        Ok(self.get_limits())
    }

    /// Rolling 5-hour session window and 7-day weekly window for Claude plan usage.
    pub fn claude_plan_windows(&self) -> Vec<PlanWindowLine> {
        let limits = self.get_limits();
        let cap_5h = limits.claude_5h_token_cap.unwrap_or(1_500_000);
        let cap_7d = limits.claude_7d_token_cap.unwrap_or(12_000_000);
        let now = Utc::now();
        let (used_5h, oldest_5h) = self.window_tokens("claude", now - Duration::hours(5));
        let (used_7d, oldest_7d) = self.window_tokens("claude", now - Duration::days(7));
        if used_5h == 0 && used_7d == 0 && limits.claude_5h_token_cap.is_none() && limits.claude_7d_token_cap.is_none() {
            return Vec::new();
        }
        let pct = |u: u64, c: u64| -> u8 {
            u.saturating_mul(100).checked_div(c).unwrap_or(0).min(100) as u8
        };
        vec![
            PlanWindowLine {
                engine: "claude".into(),
                name: "5-hour window".into(),
                used_percent: pct(used_5h, cap_5h),
                resets_at: oldest_5h.map(|t| (t + Duration::hours(5)).to_rfc3339()),
                used_tokens: used_5h,
                cap_tokens: cap_5h,
            },
            PlanWindowLine {
                engine: "claude".into(),
                name: "7-day window".into(),
                used_percent: pct(used_7d, cap_7d),
                resets_at: oldest_7d.map(|t| (t + Duration::days(7)).to_rfc3339()),
                used_tokens: used_7d,
                cap_tokens: cap_7d,
            },
        ]
    }

    fn window_tokens(&self, engine_id: &str, since: DateTime<Utc>) -> (u64, Option<DateTime<Utc>>) {
        let ledger = self.ledger.lock().unwrap_or_else(|e| e.into_inner());
        let since_s = since.to_rfc3339();
        let row: Option<(i64, Option<String>)> = ledger
            .connection()
            .query_row(
                "SELECT COALESCE(SUM(prompt_tokens - cached_prompt_tokens + completion_tokens), 0), MIN(at)
                 FROM engine_usage_events
                 WHERE engine_id = ?1 AND at >= ?2",
                params![engine_id, since_s],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .ok();
        let Some((total, oldest)) = row else {
            return (0, None);
        };
        let dt = oldest
            .and_then(|s| DateTime::parse_from_rfc3339(&s).ok())
            .map(|d| d.with_timezone(&Utc));
        (total.max(0) as u64, dt)
    }

    pub fn spend_status(&self) -> SpendStatus {
        let limits = self.get_limits();
        let today = self.summary(1).unwrap_or(Summary { bots: vec![], engines: vec![] });
        let month = self.summary(30).unwrap_or(Summary { bots: vec![], engines: vec![] });

        let sum_eng = |list: &[Totals]| -> (f64, u64, u64) {
            let mut usd = 0.0;
            let mut toks = 0u64;
            let mut turns = 0u64;
            for t in list {
                usd += estimate_usd(&t.id, t.prompt_tokens, t.cached_prompt_tokens, t.completion_tokens);
                toks = toks.saturating_add(t.prompt_tokens.saturating_add(t.completion_tokens));
                turns = turns.saturating_add(t.turns);
            }
            (usd, toks, turns)
        };
        let (today_usd, today_tokens, today_turns) = sum_eng(&today.engines);
        let (month_usd, month_tokens, _) = sum_eng(&month.engines);

        let mut warnings = Vec::new();
        if let Some(cap) = limits.daily_usd
            && today_usd >= cap
        {
            warnings.push(format!("Daily spend limit reached (~${today_usd:.2} / ${cap:.2})."));
        }
        if let Some(cap) = limits.monthly_usd
            && month_usd >= cap
        {
            warnings.push(format!("30-day spend limit reached (~${month_usd:.2} / ${cap:.2})."));
        }
        if let Some(cap) = limits.daily_tokens
            && today_tokens >= cap
        {
            warnings.push(format!("Daily token limit reached ({today_tokens} / {cap})."));
        }
        if let Some(cap) = limits.monthly_tokens
            && month_tokens >= cap
        {
            warnings.push(format!("30-day token limit reached ({month_tokens} / {cap})."));
        }

        SpendStatus {
            today_usd: (today_usd * 100.0).round() / 100.0,
            month_usd: (month_usd * 100.0).round() / 100.0,
            today_tokens,
            month_tokens,
            today_turns,
            limits,
            warnings,
        }
    }

    /// Short plain-text line for the Chief of Staff's daily brief.
    pub fn brief_spend_line(&self) -> Option<String> {
        let st = self.spend_status();
        if st.today_turns == 0 && st.month_tokens == 0 {
            return None;
        }
        let mut line = format!(
            "Today: {} turns, {} tokens (~${:.2} est.); 30-day total: ~${:.2} est.",
            st.today_turns, st.today_tokens, st.today_usd, st.month_usd
        );
        if let Some(cap) = st.limits.monthly_usd {
            line.push_str(&format!(" (monthly cap ${cap:.2})"));
        }
        if !st.warnings.is_empty() {
            line.push_str(&format!(" — {}", st.warnings.join(" ")));
        }
        Some(line)
    }

    /// The last `days` days, today among them.
    pub fn summary(&self, days: u32) -> Result<Summary, LedgerError> {
        let since = Local::now().date_naive().checked_sub_days(Days::new(u64::from(days.max(1)) - 1)).unwrap_or(NaiveDate::MIN).to_string();
        Ok(Summary { bots: self.totals("bot_id", &since)?, engines: self.totals("engine_id", &since)? })
    }

    /// `by` is one of this file's own column names.
    fn totals(&self, by: &'static str, since: &str) -> Result<Vec<Totals>, LedgerError> {
        let ledger = self.ledger.lock().unwrap_or_else(|e| e.into_inner());
        let mut ask = ledger.connection().prepare(&format!(
            "SELECT {by}, SUM(turns), SUM(guessed_turns), SUM(prompt_tokens), SUM(cached_prompt_tokens), SUM(completion_tokens)
             FROM engine_usage_days WHERE day >= ?1 GROUP BY {by} ORDER BY SUM(prompt_tokens) - SUM(cached_prompt_tokens) + SUM(completion_tokens) DESC, {by}"
        ))?;
        let count = |row: &rusqlite::Row<'_>, at: usize| row.get::<_, i64>(at).map(|n| n.max(0) as u64);
        let rows = ask.query_map([since], |row| {
            Ok(Totals {
                id: row.get(0)?,
                turns: count(row, 1)?,
                guessed_turns: count(row, 2)?,
                prompt_tokens: count(row, 3)?,
                cached_prompt_tokens: count(row, 4)?,
                completion_tokens: count(row, 5)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }
}

impl UsageSink for EngineUsageBook {
    fn used(&self, bot_id: &str, engine_id: &str, model: &str, usage: EngineUsage) {
        // A count that can't be kept never stops a turn.
        if let Err(e) = self.add(Local::now().date_naive(), bot_id, engine_id, model, usage) {
            eprintln!("engine-usage: couldn't keep a turn's count: {e}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn turns_add_up_by_bot_and_ai_and_old_days_stay_out() {
        let book = EngineUsageBook::new(Arc::new(Mutex::new(SqlLedger::open_in_memory().unwrap()))).unwrap();
        let used = |p, c| EngineUsage { prompt_tokens: p, cached_prompt_tokens: 10, completion_tokens: c, estimated: false };
        book.used("ann", "claude", "opus", used(100, 5));
        book.used("ann", "claude", "opus", used(50, 5));
        book.used("bob", "claude", "", EngineUsage { estimated: true, ..used(10, 0) });
        let old = Local::now().date_naive() - Days::new(7);
        book.add(old, "ann", "codex", "", used(9999, 0)).unwrap();
        let week = book.summary(7).unwrap();
        assert_eq!(week.engines.len(), 1);
        assert_eq!((week.engines[0].turns, week.engines[0].guessed_turns, week.engines[0].prompt_tokens), (3, 1, 160));
        assert_eq!((week.bots[0].id.as_str(), week.bots[0].completion_tokens), ("ann", 10));
        assert_eq!(book.summary(8).unwrap().engines.len(), 2);
    }
}
