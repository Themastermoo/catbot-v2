//! Written emails and what became of them. A draft leaves only by being claimed, once.

use std::sync::{Arc, Mutex};

use chrono::{DateTime, Utc};
use rusqlite::{Row, params};
use serde::{Deserialize, Serialize};
use sql_ledger::SqlLedger;
use uuid::Uuid;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Draft {
    pub draft_id: Uuid,
    pub account_id: String,
    pub bot_id: String,
    /// Addresses, with commas between.
    pub to_address: String,
    pub cc_address: String,
    pub subject: String,
    pub body: String,
    pub in_reply_to: String,
    #[serde(skip)]
    pub reply_refs: String,
    /// draft, sending, sent, failed, unsure or rejected.
    pub status: String,
    /// Why it failed, in words.
    pub problem: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct NewDraft {
    pub account_id: String,
    pub bot_id: String,
    pub to_address: String,
    #[serde(default)]
    pub cc_address: String,
    #[serde(default)]
    pub subject: String,
    pub body: String,
    #[serde(skip)]
    pub in_reply_to: String,
    #[serde(skip)]
    pub reply_refs: String,
}

pub(crate) struct Outbox(pub Arc<Mutex<SqlLedger>>);

fn when(text: String) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(&text).map(|d| d.with_timezone(&Utc)).unwrap_or_default()
}

fn from_row(r: &Row) -> rusqlite::Result<Draft> {
    Ok(Draft {
        draft_id: Uuid::parse_str(&r.get::<_, String>(0)?).unwrap_or_default(),
        account_id: r.get(1)?,
        bot_id: r.get(2)?,
        to_address: r.get(3)?,
        cc_address: r.get(4)?,
        subject: r.get(5)?,
        body: r.get(6)?,
        in_reply_to: r.get(7)?,
        reply_refs: r.get(8)?,
        status: r.get(9)?,
        problem: r.get(10)?,
        created_at: when(r.get(11)?),
        updated_at: when(r.get(12)?),
    })
}

const COLUMNS: &str = "draft_id, account_id, bot_id, to_address, cc_address, subject, body, in_reply_to, reply_refs, status, problem, created_at, updated_at";

/// Addresses with commas (or semicolons) between. A comma inside quotes belongs to the name.
pub(crate) fn split(list: &str) -> Vec<String> {
    let (mut out, mut quoted) = (vec![String::new()], false);
    for c in list.chars() {
        match c {
            '"' => {
                quoted = !quoted;
                out.last_mut().unwrap().push(c);
            }
            ',' | ';' if !quoted => out.push(String::new()),
            c => out.last_mut().unwrap().push(c),
        }
    }
    out.into_iter().map(|a| a.trim().to_string()).filter(|a| !a.is_empty()).collect()
}

impl Outbox {
    /// Drafts that were on their way when Catbot stopped: nobody knows whether they arrived.
    pub fn settle(&self) -> Result<(), rusqlite::Error> {
        self.0
            .lock()
            .unwrap()
            .connection()
            .execute("UPDATE email_outbox SET status = 'unsure', problem = 'Catbot stopped while sending it. Look in the mailbox''s Sent folder.' WHERE status = 'sending'", [])
            .map(|_| ())
    }

    pub fn list(&self) -> Result<Vec<Draft>, String> {
        let guard = self.0.lock().unwrap();
        let work = || {
            let mut stmt = guard.connection().prepare(&format!("SELECT {COLUMNS} FROM email_outbox ORDER BY created_at DESC LIMIT 100"))?;
            stmt.query_map([], from_row)?.collect::<rusqlite::Result<Vec<_>>>()
        };
        work().map_err(|e| format!("couldn't read the drafts: {e}"))
    }

    pub fn get(&self, id: Uuid) -> Result<Draft, String> {
        let guard = self.0.lock().unwrap();
        guard
            .connection()
            .query_row(&format!("SELECT {COLUMNS} FROM email_outbox WHERE draft_id = ?1"), params![id.to_string()], from_row)
            .map_err(|_| "there's no such draft".into())
    }

    pub fn add(&self, d: NewDraft) -> Result<Draft, String> {
        let (to, cc) = (split(&d.to_address), split(&d.cc_address));
        if to.is_empty() {
            return Err("who is it to?".into());
        }
        for one in to.iter().chain(&cc) {
            one.parse::<lettre::message::Mailbox>().map_err(|_| format!("“{one}” isn't an email address"))?;
        }
        if d.body.trim().is_empty() {
            return Err("the email needs a body".into());
        }
        let id = Uuid::new_v4();
        let subject: String = d.subject.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
        self.0
            .lock()
            .unwrap()
            .connection()
            .execute(
                "INSERT INTO email_outbox (draft_id, account_id, bot_id, to_address, cc_address, subject, body, in_reply_to, reply_refs, status, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 'draft', ?10, ?10)",
                params![id.to_string(), d.account_id, d.bot_id, to.join(", "), cc.join(", "), subject.trim(), d.body, d.in_reply_to, d.reply_refs, Utc::now().to_rfc3339()],
            )
            .map_err(|e| format!("couldn't save the draft: {e}"))?;
        self.get(id)
    }

    /// Takes a draft to send it. Only one caller ever gets it.
    pub fn claim(&self, id: Uuid) -> Result<Draft, String> {
        if self.turn(id, &["draft", "failed"], "sending", None)? {
            return self.get(id);
        }
        Err(match self.get(id)?.status.as_str() {
            "sent" => "it was sent already",
            "sending" => "it's being sent now",
            "unsure" => "it may have been sent already: look in the mailbox's Sent folder",
            _ => "it was turned down",
        }
        .into())
    }

    /// Moves a draft on, if it is in one of the states it may leave from.
    pub fn turn(&self, id: Uuid, from: &[&str], to: &str, problem: Option<&str>) -> Result<bool, String> {
        let from = from.iter().map(|s| format!("'{s}'")).collect::<Vec<_>>().join(", ");
        self.0
            .lock()
            .unwrap()
            .connection()
            .execute(
                &format!("UPDATE email_outbox SET status = ?2, problem = ?3, updated_at = ?4 WHERE draft_id = ?1 AND status IN ({from})"),
                params![id.to_string(), to, problem, Utc::now().to_rfc3339()],
            )
            .map(|n| n == 1)
            .map_err(|e| format!("couldn't save what became of it: {e}"))
    }
}
