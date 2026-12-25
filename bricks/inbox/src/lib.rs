//! The Inbox (`crew.news/v1`): all that waits for the person, in one list.
//!
//! - `question`: an approval that a turn waits for, or anything else that needs an answer. It goes
//!   when it is answered.
//! - `needs_fixing`: goes when things are well again.
//! - `review`: an answer to look at. Goes when it is looked at.
//! - `news`: stays for 30 days.

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use chrono::{Duration, SecondsFormat, Utc};
use crew_port::{EventPort, News, NewsKind, NewsPort, clip};
use rusqlite::{Row, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sql_ledger::{LedgerError, SqlLedger, SqlMigration};
use turn_port::{ApprovalAsk, ToolContext, ToolDef, ToolOutput, ToolProviderPort};
use uuid::Uuid;

pub const CONTRACT: &str = "inbox.items/v1";
pub const SQL_BLOCK_ID: &str = "inbox";
const KEEP_DAYS: i64 = 30;
const ITEMS_KEPT: i64 = 500;
const BODY_MAX: usize = 4000;
/// Messages from one chat in an hour: enough for real news, too few for a loop to bury the person.
const MESSAGES_HOURLY: i64 = 10;

pub fn migrations() -> Vec<SqlMigration> {
    vec![SqlMigration {
        block_id: SQL_BLOCK_ID.into(),
        revision: 1,
        description: "inbox items".into(),
        sql: "CREATE TABLE IF NOT EXISTS inbox_items (
                  id INTEGER PRIMARY KEY AUTOINCREMENT,
                  kind TEXT NOT NULL,
                  title TEXT NOT NULL,
                  body TEXT NOT NULL DEFAULT '',
                  bot_id TEXT,
                  thread_id TEXT,
                  ask_id TEXT,
                  item_key TEXT,
                  from_message INTEGER NOT NULL DEFAULT 0,
                  at TEXT NOT NULL,
                  is_read INTEGER NOT NULL DEFAULT 0
              );
              CREATE INDEX IF NOT EXISTS idx_inbox_items_key ON inbox_items(item_key);
              CREATE INDEX IF NOT EXISTS idx_inbox_items_ask ON inbox_items(ask_id);"
            .into(),
    }]
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InboxItem {
    pub id: i64,
    pub kind: NewsKind,
    pub title: String,
    pub body: String,
    pub bot_id: Option<String>,
    pub thread_id: Option<Uuid>,
    pub ask_id: Option<Uuid>,
    pub at: String,
    pub read: bool,
    /// Names what it is about, such as `task:<id>` or `review:<id>`, so the page can open it.
    pub key: Option<String>,
}

pub struct Inbox {
    ledger: Arc<Mutex<SqlLedger>>,
    events: Arc<dyn EventPort>,
}

fn stamp(at: chrono::DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn read(row: &Row<'_>) -> rusqlite::Result<InboxItem> {
    let id = |at: usize| -> rusqlite::Result<Option<Uuid>> {
        Ok(row.get::<_, Option<String>>(at)?.and_then(|s| Uuid::parse_str(&s).ok()))
    };
    Ok(InboxItem {
        id: row.get(0)?,
        kind: serde_json::from_value(json!(row.get::<_, String>(1)?)).unwrap_or(NewsKind::News),
        title: row.get(2)?,
        body: row.get(3)?,
        bot_id: row.get(4)?,
        thread_id: id(5)?,
        ask_id: id(6)?,
        at: row.get(7)?,
        read: row.get(8)?,
        key: row.get(9)?,
    })
}

const COLUMNS: &str = "id, kind, title, body, bot_id, thread_id, ask_id, at, is_read, item_key";

impl Inbox {
    /// Questions from before a restart go: the turns that asked them are gone. Those that still
    /// wait come again through `ask_opened`.
    pub fn new(ledger: Arc<Mutex<SqlLedger>>, events: Arc<dyn EventPort>) -> Result<Self, LedgerError> {
        {
            let mut guard = ledger.lock().unwrap();
            guard.apply_migrations(&migrations())?;
            guard.connection().execute("DELETE FROM inbox_items WHERE ask_id IS NOT NULL", [])?;
        }
        Ok(Self { ledger, events })
    }

    /// What waits first (questions, things to fix, reviews), then news. Newest first in each.
    pub fn list(&self, limit: usize) -> Vec<InboxItem> {
        let guard = self.ledger.lock().unwrap();
        let Ok(mut stmt) = guard
            .connection()
            .prepare(&format!("SELECT {COLUMNS} FROM inbox_items ORDER BY kind = 'news', id DESC LIMIT ?1"))
        else {
            return Vec::new();
        };
        let Ok(rows) = stmt.query_map(params![limit as i64], read) else { return Vec::new() };
        rows.flatten().collect()
    }

    /// How many wait for the person: all but news, and news not yet read.
    pub fn count(&self) -> usize {
        self.number("SELECT COUNT(*) FROM inbox_items WHERE kind <> 'news' OR is_read = 0", []) as usize
    }

    fn number(&self, sql: &str, args: impl rusqlite::Params) -> i64 {
        self.ledger.lock().unwrap().connection().query_row(sql, args, |r| r.get(0)).unwrap_or(0)
    }

    fn run(&self, sql: &str, args: impl rusqlite::Params) -> usize {
        self.ledger.lock().unwrap().connection().execute(sql, args).unwrap_or(0)
    }

    fn changed(&self, item: Option<&InboxItem>) {
        self.events.publish("inbox.changed", json!({ "item": item, "count": self.count() }));
    }

    pub fn mark_read(&self, id: i64) -> bool {
        let any = self.number("SELECT COUNT(*) FROM inbox_items WHERE id = ?1", params![id]) > 0;
        if self.run("UPDATE inbox_items SET is_read = 1 WHERE id = ?1 AND is_read = 0", params![id]) > 0 {
            self.changed(None);
        }
        any
    }

    pub fn mark_all_read(&self) {
        if self.run("UPDATE inbox_items SET is_read = 1 WHERE is_read = 0", []) > 0 {
            self.changed(None);
        }
    }

    /// The person opened a chat: its news is read.
    pub fn chat_read(&self, thread_id: Uuid) {
        if self.run("UPDATE inbox_items SET is_read = 1 WHERE thread_id = ?1 AND is_read = 0", params![thread_id.to_string()]) > 0 {
            self.changed(None);
        }
    }

    /// Takes a piece of news or a thing to fix off the list. A question has to be answered.
    pub fn dismiss(&self, id: i64) -> bool {
        let gone = self.run("DELETE FROM inbox_items WHERE id = ?1 AND kind IN ('news', 'needs_fixing')", params![id]) > 0;
        if gone {
            self.changed(None);
        }
        gone
    }

    fn put(&self, news: News, ask_id: Option<Uuid>, from_message: bool) {
        let item = {
            let guard = self.ledger.lock().unwrap();
            let conn = guard.connection();
            if let Some(key) = &news.key {
                // One item for each thing. News that was read stays as the record of an earlier run.
                let _ = conn.execute("DELETE FROM inbox_items WHERE item_key = ?1 AND (kind <> 'news' OR is_read = 0)", params![key]);
            }
            let _ = conn.execute(
                "DELETE FROM inbox_items WHERE kind = 'news' AND (at < ?1 OR id NOT IN (SELECT id FROM inbox_items ORDER BY id DESC LIMIT ?2))",
                params![stamp(Utc::now() - Duration::days(KEEP_DAYS)), ITEMS_KEPT],
            );
            let kept = conn.execute(
                "INSERT INTO inbox_items (kind, title, body, bot_id, thread_id, ask_id, item_key, from_message, at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                params![
                    json!(news.kind).as_str(),
                    clip(&news.title, 200),
                    clip(news.body.trim(), BODY_MAX),
                    news.bot_id,
                    news.thread_id.map(|t| t.to_string()),
                    ask_id.map(|a| a.to_string()),
                    news.key,
                    from_message,
                    stamp(Utc::now()),
                ],
            );
            kept.ok().and_then(|_| {
                conn.query_row(&format!("SELECT {COLUMNS} FROM inbox_items WHERE id = ?1"), params![conn.last_insert_rowid()], read).ok()
            })
        };
        self.changed(item.as_ref());
    }

    /// The host passes on `ask.opened`.
    pub fn ask_opened(&self, ask: &ApprovalAsk) {
        self.ask_closed(ask.ask_id);
        let news = News {
            kind: NewsKind::Question,
            title: ask.summary.clone(),
            body: ask.detail.clone(),
            bot_id: Some(ask.bot_id.clone()),
            thread_id: ask.thread_id,
            key: None,
        };
        self.put(news, Some(ask.ask_id), false);
    }

    /// The host passes on `ask.closed`: answered here, in its chat, or gone with its turn.
    pub fn ask_closed(&self, ask_id: Uuid) {
        if self.run("DELETE FROM inbox_items WHERE ask_id = ?1", params![ask_id.to_string()]) > 0 {
            self.changed(None);
        }
    }
}

impl NewsPort for Inbox {
    fn tell(&self, news: News) {
        self.put(news, None, false);
    }
    fn settle(&self, key: &str) {
        if self.run("DELETE FROM inbox_items WHERE item_key = ?1 AND kind <> 'news'", params![key]) > 0 {
            self.changed(None);
        }
    }
}

#[async_trait]
impl ToolProviderPort for Inbox {
    fn provider_id(&self) -> &str {
        "inbox"
    }

    async fn tools(&self, _ctx: &ToolContext) -> Vec<ToolDef> {
        vec![ToolDef {
            name: "message_person".into(),
            description: "Put a message in the person's Inbox. Use it for something they should see even when they do not watch this chat, such as what a scheduled run found. Use it sparingly: your normal reply reaches them here.".into(),
            parameters: json!({
                "type": "object",
                "properties": { "text": { "type": "string", "description": "The message, written to the person." } },
                "required": ["text"],
            }),
        }]
    }

    async fn call(&self, ctx: &ToolContext, tool: &str, args: &Value) -> ToolOutput {
        let text = args["text"].as_str().unwrap_or_default().trim();
        if tool != "message_person" {
            return ToolOutput::failed(format!("There is no tool {tool}."));
        }
        if text.is_empty() {
            return ToolOutput::failed("Say something in \"text\".");
        }
        let chat = ctx.thread_id.map(|t| t.to_string()).unwrap_or_default();
        let sent = self.number(
            "SELECT COUNT(*) FROM inbox_items WHERE from_message = 1 AND COALESCE(thread_id, '') = ?1 AND bot_id = ?2 AND at > ?3",
            params![chat, ctx.bot_id, stamp(Utc::now() - Duration::hours(1))],
        );
        if sent >= MESSAGES_HOURLY {
            return ToolOutput::failed(format!("{MESSAGES_HOURLY} messages in an hour is the most from one chat. Put it in your reply."));
        }
        let news = News {
            kind: NewsKind::News,
            title: crew_port::short(text, 100),
            body: text.into(),
            bot_id: Some(ctx.bot_id.clone()),
            thread_id: ctx.thread_id,
            key: None,
        };
        self.put(news, None, true);
        ToolOutput::ok("It is in their Inbox. Their answer comes as their next message in this chat.")
    }
}
