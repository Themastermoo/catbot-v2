//! What each bot used on each AI, by day (`engine.usage/v1`).

use std::sync::{Arc, Mutex};

use chrono::{Days, Local, NaiveDate};
use engine_port::{EngineUsage, UsageSink};
use rusqlite::params;
use serde::Serialize;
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
    }]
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
        Ok(())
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
