//! The review check (`review.items/v1`): for bots that have it on, an answer to the person gets
//! another look before it counts as done. "Needs work" sends the bot back to it.
//!
//! Work that one bot does for another is looked at by the bot that asked (`team-runner`).

use std::sync::{Arc, Mutex};

use chrono::{SecondsFormat, Utc};
use crew_port::{CrewLinks, News, NewsKind, short};
use rusqlite::params;
use serde::Serialize;
use serde_json::json;
use sql_ledger::{LedgerError, SqlLedger, SqlMigration};
use tokio::sync::watch;
use turn_port::{NoObserver, TurnError, TurnOrigin, TurnRequest, TurnRunnerPort};
use uuid::Uuid;

pub const CONTRACT: &str = "review.items/v1";
pub const SQL_BLOCK_ID: &str = "review_check";

pub fn migrations() -> Vec<SqlMigration> {
    vec![SqlMigration {
        block_id: SQL_BLOCK_ID.into(),
        revision: 1,
        description: "bots with the review check on, and answers to look at".into(),
        sql: "CREATE TABLE IF NOT EXISTS review_check_bots (bot_id TEXT PRIMARY KEY);
              CREATE TABLE IF NOT EXISTS review_check_items (
                  id TEXT PRIMARY KEY,
                  bot_id TEXT NOT NULL,
                  thread_id TEXT NOT NULL,
                  excerpt TEXT NOT NULL,
                  at TEXT NOT NULL
              );"
        .into(),
    }]
}

/// An answer that waits for the person's look.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Review {
    pub id: Uuid,
    pub bot_id: String,
    pub thread_id: Uuid,
    pub excerpt: String,
    pub at: String,
}

#[derive(Clone)]
pub struct ReviewCheck {
    ledger: Arc<Mutex<SqlLedger>>,
    links: CrewLinks,
}

impl ReviewCheck {
    pub fn new(ledger: Arc<Mutex<SqlLedger>>, links: CrewLinks) -> Result<Self, LedgerError> {
        ledger.lock().unwrap().apply_migrations(&migrations())?;
        Ok(Self { ledger, links })
    }

    fn run(&self, sql: &str, args: impl rusqlite::Params) -> usize {
        self.ledger.lock().unwrap().connection().execute(sql, args).unwrap_or(0)
    }

    pub fn is_on(&self, bot_id: &str) -> bool {
        self.bots().iter().any(|b| b == bot_id)
    }

    pub fn bots(&self) -> Vec<String> {
        let guard = self.ledger.lock().unwrap();
        let Ok(mut stmt) = guard.connection().prepare("SELECT bot_id FROM review_check_bots ORDER BY bot_id") else { return Vec::new() };
        let Ok(rows) = stmt.query_map([], |r| r.get(0)) else { return Vec::new() };
        rows.flatten().collect()
    }

    pub fn set(&self, bot_id: &str, on: bool) {
        if on {
            self.run("INSERT OR IGNORE INTO review_check_bots (bot_id) VALUES (?1)", params![bot_id]);
        } else {
            self.run("DELETE FROM review_check_bots WHERE bot_id = ?1", params![bot_id]);
            for r in self.open().into_iter().filter(|r| r.bot_id == bot_id) {
                self.close(r.id);
            }
        }
    }

    pub fn open(&self) -> Vec<Review> {
        let guard = self.ledger.lock().unwrap();
        let Ok(mut stmt) = guard.connection().prepare("SELECT id, bot_id, thread_id, excerpt, at FROM review_check_items ORDER BY at DESC") else {
            return Vec::new();
        };
        let id = |s: String| Uuid::parse_str(&s).unwrap_or_default();
        let Ok(rows) = stmt.query_map([], |r| Ok(Review { id: id(r.get(0)?), bot_id: r.get(1)?, thread_id: id(r.get(2)?), excerpt: r.get(3)?, at: r.get(4)? })) else {
            return Vec::new();
        };
        rows.flatten().collect()
    }

    fn close(&self, id: Uuid) {
        self.run("DELETE FROM review_check_items WHERE id = ?1", params![id.to_string()]);
        self.links.news.settle(&format!("review:{id}"));
        self.links.events.publish("review.changed", json!({ "closed": id }));
    }

    /// The host passes on `turn.finished` for turns that the person started. A chat has one open
    /// review: the newest answer's.
    pub fn answered(&self, bot_id: &str, thread_id: Uuid, reply: &str) {
        for old in self.open().into_iter().filter(|r| r.thread_id == thread_id) {
            self.close(old.id);
        }
        if reply.trim().is_empty() || !self.is_on(bot_id) {
            return;
        }
        let r = Review {
            id: Uuid::new_v4(),
            bot_id: bot_id.into(),
            thread_id,
            excerpt: short(reply, 200),
            at: Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true),
        };
        self.run(
            "INSERT INTO review_check_items (id, bot_id, thread_id, excerpt, at) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![r.id.to_string(), r.bot_id, r.thread_id.to_string(), r.excerpt, r.at],
        );
        self.links.news.tell(News {
            kind: NewsKind::Review,
            title: format!("Review {}'s answer", self.links.crew.name_of(bot_id)),
            body: r.excerpt.clone(),
            bot_id: Some(bot_id.into()),
            thread_id: Some(thread_id),
            key: Some(format!("review:{}", r.id)),
        });
        self.links.events.publish("review.changed", json!({ "review": r }));
    }

    /// Looks good, or needs work: then the bot goes back to it, with the person's words.
    pub fn answer(&self, id: Uuid, good: bool, note: &str) -> Result<(), String> {
        let r = self.open().into_iter().find(|r| r.id == id).ok_or("That review is closed already.")?;
        if !good && !self.links.turns.ready() {
            return Err("Chat is not ready yet. Try again in a moment.".into());
        }
        self.close(id);
        if good {
            return Ok(());
        }
        let note = note.trim();
        let what = if note.is_empty() { "Find what is wrong or missing and fix it. If you cannot tell, ask what to change.".to_string() } else { format!("They say:\n\n{note}") };
        let me = self.clone();
        tokio::spawn(async move {
            let (_keep, cancel) = watch::channel(false);
            let request = TurnRequest {
                turn_id: Uuid::new_v4(),
                bot_id: r.bot_id.clone(),
                thread_id: Some(r.thread_id),
                text: format!("Your last answer here needs work. {what}"),
                attachments: Vec::new(),
                origin: TurnOrigin::Person,
                engine_id: None,
                model: None,
                cancel,
            };
            if let Err(why) = me.links.turns.run_turn(request, Arc::new(NoObserver)).await
                && why != TurnError::Stopped
            {
                me.links.news.tell(News {
                    kind: NewsKind::NeedsFixing,
                    title: format!("{} could not go back to its answer", me.links.crew.name_of(&r.bot_id)),
                    body: why.to_string(),
                    bot_id: Some(r.bot_id),
                    thread_id: Some(r.thread_id),
                    key: Some(format!("review:{id}")),
                });
            }
        });
        Ok(())
    }
}
