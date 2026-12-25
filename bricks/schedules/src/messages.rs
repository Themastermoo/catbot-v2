//! Messages written now and sent to a chat or a channel at a set time.

use chrono::{DateTime, Duration, Utc};
use crew_port::{News, NewsKind, short};
use rusqlite::{Row, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::sync::Arc;
use tokio::sync::watch;
use turn_port::{NoObserver, TurnOrigin, TurnRequest, TurnRunnerPort};
use uuid::Uuid;

use crate::{Schedules, home_zone, parse_at, stamp, zone};

const WAITING_MAX: i64 = 500;
const TEXT_MAX: usize = 100_000;
/// How late one may go out before it says so.
const GRACE_MINUTES: i64 = 2;
const DONE_KEPT: i64 = 50;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MessageState {
    Waiting,
    /// Its bot has it, or is still at work on something before it.
    Sending,
    Sent,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScheduledMessage {
    pub id: Uuid,
    pub bot_id: Option<String>,
    pub thread_id: Option<Uuid>,
    pub channel_id: Option<String>,
    pub text: String,
    pub at: String,
    pub state: MessageState,
    /// It went out after its time, because Catbot was closed or the computer slept.
    pub late: bool,
    pub sent_at: Option<String>,
    pub error: Option<String>,
}

const COLUMNS: &str = "id, bot_id, thread_id, channel_id, text, at, state, late, sent_at, error";

fn read(row: &Row<'_>) -> rusqlite::Result<ScheduledMessage> {
    Ok(ScheduledMessage {
        id: Uuid::parse_str(&row.get::<_, String>(0)?).unwrap_or_default(),
        bot_id: row.get(1)?,
        thread_id: row.get::<_, Option<String>>(2)?.and_then(|s| Uuid::parse_str(&s).ok()),
        channel_id: row.get(3)?,
        text: row.get(4)?,
        at: row.get(5)?,
        state: serde_json::from_value(json!(row.get::<_, String>(6)?)).unwrap_or(MessageState::Failed),
        late: row.get(7)?,
        sent_at: row.get(8)?,
        error: row.get(9)?,
    })
}

impl Schedules {
    pub fn messages(&self) -> Vec<ScheduledMessage> {
        self.some_messages("ORDER BY state <> 'waiting', at", [])
    }

    fn some_messages(&self, tail: &str, args: impl rusqlite::Params) -> Vec<ScheduledMessage> {
        let guard = self.inner.ledger.lock().unwrap();
        let Ok(mut stmt) = guard.connection().prepare(&format!("SELECT {COLUMNS} FROM schedules_messages {tail}")) else { return Vec::new() };
        let Ok(rows) = stmt.query_map(args, read) else { return Vec::new() };
        rows.flatten().collect()
    }

    fn message(&self, id: Uuid) -> Option<ScheduledMessage> {
        self.some_messages("WHERE id = ?1", params![id.to_string()]).pop()
    }

    /// `{bot_id, thread_id?, text, at, time_zone?}` or `{channel_id, text, at}`. `at` is a time with a
    /// zone, a wall-clock time in `time_zone`, or milliseconds.
    pub fn schedule_message(&self, body: &Value, now: DateTime<Utc>) -> Result<ScheduledMessage, String> {
        let text = body["text"].as_str().unwrap_or_default().trim();
        if text.is_empty() {
            return Err("Write the message first.".into());
        }
        if text.len() > TEXT_MAX {
            return Err("The message is too long.".into());
        }
        let at = match &body["at"] {
            Value::Number(ms) => ms.as_i64().and_then(DateTime::from_timestamp_millis).ok_or("Choose a time.")?,
            other => parse_at(other.as_str().unwrap_or_default(), zone(body["time_zone"].as_str().unwrap_or(&home_zone()))?)?,
        };
        if at <= now {
            return Err("Choose a time that has not passed.".into());
        }
        if at > now + Duration::days(366) {
            return Err("Choose a time within a year.".into());
        }
        let channel_id = body["channel_id"].as_str().map(str::to_string);
        let thread_id = body["thread_id"].as_str().and_then(|s| Uuid::parse_str(s).ok());
        let bot_id = body["bot_id"].as_str().map(str::to_string);
        if channel_id.is_none() && !bot_id.as_deref().is_some_and(|b| self.inner.links.crew.bot(b).is_some()) {
            return Err("Choose the bot or the channel that gets it.".into());
        }
        if let Some(thread) = thread_id
            && !self.inner.links.desk.exists(thread)
        {
            return Err("That chat is gone.".into());
        }
        let id = Uuid::new_v4();
        {
            let guard = self.inner.ledger.lock().unwrap();
            let conn = guard.connection();
            let waiting: i64 = conn
                .query_row("SELECT COUNT(*) FROM schedules_messages WHERE state = 'waiting'", [], |r| r.get(0))
                .unwrap_or(0);
            if waiting >= WAITING_MAX {
                return Err(format!("{WAITING_MAX} messages wait already."));
            }
            conn.execute(
                "INSERT INTO schedules_messages (id, bot_id, thread_id, channel_id, text, at, state, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'waiting', ?7)",
                params![id.to_string(), bot_id, thread_id.map(|t| t.to_string()), channel_id, text, stamp(at), stamp(now)],
            )
            .map_err(|e| format!("Catbot could not save it: {e}"))?;
        }
        self.message_changed(id);
        self.message(id).ok_or_else(|| "Catbot could not save it.".into())
    }

    /// Cancels one that waits, or takes a failed one off the list.
    pub fn delete_message(&self, id: Uuid) -> bool {
        let gone = self
            .inner
            .ledger
            .lock()
            .unwrap()
            .connection()
            .execute("DELETE FROM schedules_messages WHERE id = ?1 AND state <> 'sending'", params![id.to_string()])
            .unwrap_or(0)
            > 0;
        if gone {
            self.inner.links.events.publish("scheduled_message.changed", json!({ "deleted": id }));
        }
        gone
    }

    fn message_changed(&self, id: Uuid) {
        self.inner.links.events.publish("scheduled_message.changed", json!({ "message": self.message(id) }));
    }

    /// One that was going out when Catbot closed may be in its chat or not: say so, and do not send
    /// it twice.
    pub(crate) fn mark_cut_off_messages(&self) {
        let _ = self.inner.ledger.lock().unwrap().connection().execute(
            "UPDATE schedules_messages SET state = 'failed',
                 error = 'Catbot closed while this went out. Look in the chat before you send it again.'
             WHERE state = 'sending'",
            [],
        );
    }

    pub(crate) fn send_due(&self, now: DateTime<Utc>) {
        let due = self.some_messages("WHERE state = 'waiting' AND at <= ?1 ORDER BY at", params![stamp(now)]);
        for m in due {
            let at = DateTime::parse_from_rfc3339(&m.at).map(|t| t.with_timezone(&Utc)).unwrap_or(now);
            let late = at < self.inner.started || now - at > Duration::minutes(GRACE_MINUTES);
            let taken = self.inner.ledger.lock().unwrap().connection().execute(
                "UPDATE schedules_messages SET state = 'sending', late = ?1 WHERE id = ?2 AND state = 'waiting'",
                params![late, m.id.to_string()],
            );
            if taken != Ok(1) {
                continue;
            }
            self.message_changed(m.id);
            let me = self.clone();
            tokio::spawn(async move {
                let result = me.deliver(&m, late).await;
                me.message_ended(&m, result);
            });
        }
    }

    async fn deliver(&self, m: &ScheduledMessage, late: bool) -> Result<(), String> {
        let links = &self.inner.links;
        if let Some(channel) = &m.channel_id {
            let door = self.inner.channels.as_ref().ok_or("Channels are off.")?;
            return door.say(channel, &m.text);
        }
        let bot = m.bot_id.as_deref().and_then(|b| links.crew.bot(b)).ok_or("Its bot is gone.")?;
        let thread = match m.thread_id {
            Some(thread) if links.desk.exists(thread) => thread,
            Some(_) => return Err("Its chat is gone.".into()),
            None => links.desk.main_chat(&bot.id)?,
        };
        if late {
            links.desk.note(thread, "The next message was set for an earlier time. It goes out late: Catbot was closed then.", &json!({ "scheduled_message": m.id }));
        }
        // Kept until the turn ends: a sender that is gone would read as Stop.
        let (_keep, cancel) = watch::channel(false);
        let request = TurnRequest {
            turn_id: Uuid::new_v4(),
            bot_id: bot.id,
            thread_id: Some(thread),
            text: m.text.clone(),
            attachments: Vec::new(),
            origin: TurnOrigin::Person,
            engine_id: None,
            model: None,
            cancel,
        };
        match links.turns.run_turn(request, Arc::new(NoObserver)).await {
            // The person stopped the answer. The message itself went out.
            Ok(_) | Err(turn_port::TurnError::Stopped) => Ok(()),
            Err(why) => Err(why.to_string()),
        }
    }

    fn message_ended(&self, m: &ScheduledMessage, result: Result<(), String>) {
        let why = result.err();
        {
            let guard = self.inner.ledger.lock().unwrap();
            let conn = guard.connection();
            let _ = conn.execute(
                "UPDATE schedules_messages SET state = ?1, sent_at = ?2, error = ?3 WHERE id = ?4",
                params![if why.is_some() { "failed" } else { "sent" }, stamp(Utc::now()), why, m.id.to_string()],
            );
            let _ = conn.execute(
                "DELETE FROM schedules_messages WHERE state = 'sent' AND id NOT IN
                     (SELECT id FROM schedules_messages WHERE state = 'sent' ORDER BY sent_at DESC LIMIT ?1)",
                params![DONE_KEPT],
            );
        }
        self.message_changed(m.id);
        if let Some(why) = why {
            self.inner.links.news.tell(News {
                kind: NewsKind::NeedsFixing,
                title: format!("A scheduled message did not go out: {}", short(&m.text, 60)),
                body: why,
                bot_id: m.bot_id.clone(),
                thread_id: m.thread_id,
                key: Some(format!("message:{}", m.id)),
            });
        }
    }
}
