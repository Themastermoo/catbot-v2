//! Channels, their members and their messages, as kept.

use std::sync::{Arc, Mutex};

use chrono::{DateTime, SecondsFormat, Utc};
use crew_port::TeamCard;
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::Serialize;
use sql_ledger::{LedgerError, SqlLedger};
use uuid::Uuid;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Channel {
    pub id: String,
    pub name: String,
    pub topic: String,
    /// What every bot in it is told.
    pub instructions: String,
    /// All members answer a message that names nobody, a few at once.
    pub burst_mode: bool,
    pub max_concurrency: usize,
    /// The team whose chat this is. Its name, members and lead follow the team.
    pub team_id: Option<String>,
    /// In the order they joined.
    pub members: Vec<String>,
    pub lead: Option<String>,
    pub created_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ChannelMessage {
    /// Its place in the order of all messages.
    #[serde(skip)]
    pub row: i64,
    pub id: Uuid,
    pub channel_id: String,
    pub sender_id: String,
    pub sender_is_bot: bool,
    pub body: String,
    /// "message", or "note": a line that nobody said.
    pub kind: String,
    /// The chat where its bot wrote it.
    pub thread_id: Option<Uuid>,
    pub created_at: String,
}

/// A scheduled job from before the `schedules` brick.
#[derive(Debug, Clone)]
pub struct OldJob {
    pub id: Uuid,
    pub name: String,
    pub bot_id: String,
    pub prompt: String,
    pub next_run_at: DateTime<Utc>,
    pub interval_seconds: Option<i64>,
    pub enabled: bool,
}

pub(crate) struct ChannelStore {
    ledger: Arc<Mutex<SqlLedger>>,
}

pub(crate) fn stamp() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Nanos, true)
}

fn trouble(e: rusqlite::Error) -> String {
    match e {
        rusqlite::Error::SqliteFailure(err, _) if err.extended_code == rusqlite::ffi::SQLITE_CONSTRAINT_UNIQUE => {
            "There is a channel with that name already.".into()
        }
        e => format!("Catbot could not save it: {e}"),
    }
}

const CHANNEL: &str = "id, name, topic, instructions, burst_mode, max_concurrency, team_id, created_at";
const MESSAGE: &str = "rowid, id, channel_id, sender_id, sender_is_bot, body, kind, thread_id, created_at";

fn message(r: &Row<'_>) -> rusqlite::Result<ChannelMessage> {
    Ok(ChannelMessage {
        row: r.get(0)?,
        id: Uuid::parse_str(&r.get::<_, String>(1)?).unwrap_or_default(),
        channel_id: r.get(2)?,
        sender_id: r.get(3)?,
        sender_is_bot: r.get(4)?,
        body: r.get(5)?,
        kind: r.get(6)?,
        thread_id: r.get::<_, Option<String>>(7)?.and_then(|s| Uuid::parse_str(&s).ok()),
        created_at: r.get(8)?,
    })
}

impl ChannelStore {
    pub fn new(ledger: Arc<Mutex<SqlLedger>>) -> Result<Self, LedgerError> {
        ledger.lock().unwrap().apply_migrations(&crate::migrations())?;
        Ok(Self { ledger })
    }

    fn with<T>(&self, f: impl FnOnce(&Connection) -> rusqlite::Result<T>) -> Result<T, String> {
        f(self.ledger.lock().unwrap().connection()).map_err(trouble)
    }

    pub fn list(&self) -> Vec<Channel> {
        self.some("ORDER BY name COLLATE NOCASE", [])
    }

    pub fn get(&self, id: &str) -> Option<Channel> {
        self.some("WHERE id = ?1", params![id]).pop()
    }

    fn some(&self, tail: &str, args: impl rusqlite::Params) -> Vec<Channel> {
        self.with(|conn| {
            let mut stmt = conn.prepare(&format!("SELECT {CHANNEL} FROM team_channels {tail}"))?;
            let mut found = stmt
                .query_map(args, |r| {
                    Ok(Channel {
                        id: r.get(0)?,
                        name: r.get(1)?,
                        topic: r.get(2)?,
                        instructions: r.get(3)?,
                        burst_mode: r.get(4)?,
                        max_concurrency: r.get::<_, i64>(5)?.clamp(1, 10) as usize,
                        team_id: r.get(6)?,
                        members: Vec::new(),
                        lead: None,
                        created_at: r.get(7)?,
                    })
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            for channel in &mut found {
                let mut stmt = conn.prepare("SELECT bot_id, role FROM channel_members WHERE channel_id = ?1 ORDER BY joined_at, bot_id")?;
                let rows = stmt.query_map(params![channel.id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
                for (bot, role) in rows.flatten() {
                    if role == "lead" && channel.lead.is_none() {
                        channel.lead = Some(bot.clone());
                    }
                    channel.members.push(bot);
                }
            }
            Ok(found)
        })
        .unwrap_or_default()
    }

    /// Saves the channel as given, its members and lead too.
    pub fn save(&self, channel: &Channel) -> Result<(), String> {
        let mut guard = self.ledger.lock().unwrap();
        let mut write = || -> rusqlite::Result<()> {
            let tx = guard.connection_mut().transaction()?;
            tx.execute(
                &format!(
                    "INSERT INTO team_channels ({CHANNEL}) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                     ON CONFLICT(id) DO UPDATE SET name = excluded.name, topic = excluded.topic, instructions = excluded.instructions,
                         burst_mode = excluded.burst_mode, max_concurrency = excluded.max_concurrency, team_id = excluded.team_id"
                ),
                params![
                    channel.id,
                    channel.name,
                    channel.topic,
                    channel.instructions,
                    channel.burst_mode,
                    channel.max_concurrency as i64,
                    channel.team_id,
                    channel.created_at
                ],
            )?;
            tx.execute("DELETE FROM channel_members WHERE channel_id = ?1", params![channel.id])?;
            for (n, bot) in channel.members.iter().enumerate() {
                tx.execute(
                    "INSERT OR IGNORE INTO channel_members (channel_id, bot_id, role, joined_at) VALUES (?1, ?2, ?3, ?4)",
                    params![channel.id, bot, if channel.lead.as_ref() == Some(bot) { "lead" } else { "member" }, format!("{n:06}")],
                )?;
            }
            tx.commit()
        };
        write().map_err(trouble)
    }

    pub fn delete(&self, id: &str) -> Result<(), String> {
        self.with(|conn| {
            // Said here too: older databases may not enforce the cascade.
            for table in ["channel_messages", "channel_members", "channel_seats"] {
                conn.execute(&format!("DELETE FROM {table} WHERE channel_id = ?1"), params![id])?;
            }
            conn.execute("DELETE FROM team_channels WHERE id = ?1", params![id]).map(|_| ())
        })
    }

    pub fn post(&self, channel_id: &str, sender: &str, is_bot: bool, body: &str, kind: &str, thread: Option<Uuid>) -> Result<ChannelMessage, String> {
        self.with(|conn| {
            conn.execute(
                "INSERT INTO channel_messages (id, channel_id, sender_id, sender_is_bot, body, kind, thread_id, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![Uuid::new_v4().to_string(), channel_id, sender, is_bot, body, kind, thread.map(|t| t.to_string()), stamp()],
            )?;
            conn.query_row(&format!("SELECT {MESSAGE} FROM channel_messages WHERE rowid = ?1"), params![conn.last_insert_rowid()], message)
        })
    }

    /// Nothing was ever said in it. False when that can't be read.
    fn silent(&self, channel_id: &str) -> bool {
        self.with(|conn| conn.query_row("SELECT NOT EXISTS(SELECT 1 FROM channel_messages WHERE channel_id = ?1)", params![channel_id], |r| r.get(0)))
            .unwrap_or(false)
    }

    /// The newest ones, in the order they were said.
    pub fn messages(&self, channel_id: &str, limit: usize) -> Vec<ChannelMessage> {
        self.after(channel_id, 0, limit)
    }

    /// The newest ones after a row, in the order they were said.
    pub fn after(&self, channel_id: &str, row: i64, limit: usize) -> Vec<ChannelMessage> {
        self.with(|conn| {
            let mut stmt = conn.prepare(&format!(
                "SELECT * FROM (SELECT {MESSAGE} FROM channel_messages WHERE channel_id = ?1 AND rowid > ?2 ORDER BY rowid DESC LIMIT ?3) ORDER BY rowid"
            ))?;
            stmt.query_map(params![channel_id, row, limit as i64], message)?.collect()
        })
        .unwrap_or_default()
    }

    /// The chat a bot uses for this channel, and the last message it was shown.
    pub fn seat(&self, channel_id: &str, bot_id: &str) -> Option<(Uuid, i64)> {
        self.with(|conn| {
            conn.query_row(
                "SELECT thread_id, seen FROM channel_seats WHERE channel_id = ?1 AND bot_id = ?2",
                params![channel_id, bot_id],
                |r| Ok((r.get::<_, String>(0)?, r.get(1)?)),
            )
            .optional()
        })
        .ok()
        .flatten()
        .and_then(|(t, seen)| Some((Uuid::parse_str(&t).ok()?, seen)))
    }

    pub fn set_seat(&self, channel_id: &str, bot_id: &str, thread: Uuid, seen: i64) {
        let _ = self.with(|conn| {
            conn.execute(
                "INSERT OR REPLACE INTO channel_seats (channel_id, bot_id, thread_id, seen) VALUES (?1, ?2, ?3, ?4)",
                params![channel_id, bot_id, thread.to_string(), seen],
            )
        });
    }

    /// The channel and bot that use this chat.
    pub fn seat_of(&self, thread: Uuid) -> Option<(String, String)> {
        self.with(|conn| {
            conn.query_row("SELECT channel_id, bot_id FROM channel_seats WHERE thread_id = ?1", params![thread.to_string()], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .optional()
        })
        .ok()
        .flatten()
    }

    /// Makes the team chats fit the teams. Answers the ids of those that changed.
    pub fn sync(&self, teams: &[TeamCard]) -> Vec<String> {
        let mut changed = Vec::new();
        let all = self.list();
        // A team that is gone: its chat goes on as an ordinary channel, if anything was said in it.
        for old in all.iter().filter(|c| c.team_id.as_ref().is_some_and(|t| !teams.iter().any(|x| &x.id == t))) {
            if self.silent(&old.id) {
                if self.delete(&old.id).is_ok() {
                    changed.push(old.id.clone());
                }
            } else if self.save(&Channel { team_id: None, ..old.clone() }).is_ok() {
                changed.push(old.id.clone());
            }
        }
        for team in teams {
            let now = all.iter().find(|c| c.team_id.as_ref() == Some(&team.id));
            // A team without bots gets no chat yet, but keeps the one it has.
            if team.members.is_empty() && now.is_none() {
                continue;
            }
            // The team's own lead, else the one the person chose here, else the first bot.
            let lead = team
                .lead
                .clone()
                .or_else(|| now.and_then(|c| c.lead.clone()))
                .filter(|l| team.members.contains(l))
                .or_else(|| team.members.first().cloned());
            let taken = |name: &str| all.iter().any(|c| c.name.eq_ignore_ascii_case(name) && c.team_id.as_ref() != Some(&team.id));
            let name = std::iter::once(team.name.clone())
                .chain(std::iter::once(format!("{} team", team.name)))
                .chain((2..).map(|n| format!("{} team {n}", team.name)))
                .find(|name| !taken(name))
                .unwrap_or_default();
            let wanted = match now {
                Some(c) => Channel { name, members: team.members.clone(), lead, ..c.clone() },
                None => Channel {
                    id: Uuid::new_v4().to_string(),
                    name,
                    topic: String::new(),
                    instructions: String::new(),
                    burst_mode: false,
                    max_concurrency: 4,
                    team_id: Some(team.id.clone()),
                    members: team.members.clone(),
                    lead,
                    created_at: stamp(),
                },
            };
            if now != Some(&wanted) && self.save(&wanted).is_ok() {
                changed.push(wanted.id);
            }
        }
        changed
    }

    /// Jobs that the older `scheduled_jobs` table still holds. They leave it as they are answered,
    /// so call `keep` for each before the next start.
    pub fn take_old_jobs(&self, mut keep: impl FnMut(&OldJob) -> Result<(), String>) {
        let jobs = self
            .with(|conn| {
                let mut stmt = conn.prepare("SELECT id, name, bot_id, prompt, next_run_at, interval_seconds, enabled FROM scheduled_jobs")?;
                let rows = stmt.query_map([], |r| {
                    let at = DateTime::parse_from_rfc3339(&r.get::<_, String>(4)?).map(|t| t.with_timezone(&Utc)).unwrap_or_else(|_| Utc::now());
                    Ok(OldJob {
                        id: Uuid::parse_str(&r.get::<_, String>(0)?).unwrap_or_else(|_| Uuid::new_v4()),
                        name: r.get(1)?,
                        bot_id: r.get(2)?,
                        prompt: r.get(3)?,
                        next_run_at: at,
                        interval_seconds: r.get(5)?,
                        enabled: r.get(6)?,
                    })
                })?;
                rows.collect::<rusqlite::Result<Vec<_>>>()
            })
            .unwrap_or_default();
        for job in jobs {
            if keep(&job).is_ok() {
                let _ = self.with(|conn| conn.execute("DELETE FROM scheduled_jobs WHERE id = ?1", params![job.id.to_string()]));
            }
        }
    }
}
