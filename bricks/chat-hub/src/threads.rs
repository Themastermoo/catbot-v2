//! Chats and their messages.

use chrono::{DateTime, Utc};
use infer_port::TokenUsage;
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::{ChatHubError, SqliteChatHub, parse_dt, titles};

/// The most reactions a message keeps.
const MOST_REACTIONS: usize = 20;
const MOST_DRAFT: usize = 100_000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatThread {
    pub thread_id: Uuid,
    pub bot_id: String,
    pub title: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    #[serde(default)]
    pub archived: bool,
    #[serde(default)]
    pub main: bool,
    #[serde(default)]
    pub folder: String,
    /// Words the person has not sent yet.
    #[serde(default)]
    pub draft: String,
    /// What made this chat, when it was not the person: `schedule:<id>`, `handoff:<id>`.
    #[serde(default)]
    pub origin: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolTraceItem {
    pub tool: String,
    pub args: Value,
    pub ok: bool,
    pub output_preview: String,
}

/// A file with a message, on the Asset Bus.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatAttachment {
    pub asset_id: Uuid,
    pub name: String,
    pub mime: String,
    pub bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatMessage {
    pub id: i64,
    pub thread_id: Uuid,
    pub role: String,
    pub sender: String,
    pub content: String,
    pub slot_id: Option<String>,
    pub usage: TokenUsage,
    pub tool_trace: Vec<ToolTraceItem>,
    pub created_at: DateTime<Utc>,
    #[serde(default)]
    pub attachments: Vec<ChatAttachment>,
    #[serde(default)]
    pub reactions: Vec<String>,
    /// What Catbot said about the turn: another AI took over, older steps were folded.
    #[serde(default)]
    pub notices: Vec<String>,
    #[serde(default)]
    pub turn_id: Option<Uuid>,
    #[serde(default)]
    pub stopped_early: bool,
    /// What a line that nobody said (role `note`) is about, for the page: a hand-off, a picture.
    #[serde(default)]
    pub detail: Option<Value>,
}

/// A message to save.
#[derive(Debug, Clone, Default)]
pub struct NewMessage {
    pub role: String,
    pub sender: String,
    pub content: String,
    pub slot_id: Option<String>,
    pub usage: Option<TokenUsage>,
    pub tool_trace: Vec<ToolTraceItem>,
    pub attachments: Vec<ChatAttachment>,
    pub notices: Vec<String>,
    pub turn_id: Option<Uuid>,
    pub stopped_early: bool,
    pub detail: Option<Value>,
}

/// What a PATCH of a chat changes; what is left out stays.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct ThreadPatch {
    pub title: Option<String>,
    pub archived: Option<bool>,
    pub main: Option<bool>,
    pub folder: Option<String>,
}

/// One message that a search found.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ChatHit {
    pub thread_id: Uuid,
    pub bot_id: String,
    pub title: String,
    pub archived: bool,
    /// None: the chat's name matched.
    pub message_id: Option<i64>,
    pub role: Option<String>,
    pub snippet: String,
    pub at: DateTime<Utc>,
}

const THREAD_COLUMNS: &str = "thread_id, bot_id, title, created_at, updated_at, archived, is_main, folder, draft, origin_key";
const MESSAGE_COLUMNS: &str = "id, thread_id, role, sender, content, slot_id, prompt_tokens, cached_tokens, completion_tokens, \
     tool_trace_json, created_at, attachments_json, reactions_json, notices_json, turn_id, stopped_early, detail_json";

fn thread_row(r: &Row<'_>) -> rusqlite::Result<ChatThread> {
    Ok(ChatThread {
        thread_id: Uuid::parse_str(&r.get::<_, String>(0)?).unwrap_or_default(),
        bot_id: r.get(1)?,
        title: r.get(2)?,
        created_at: parse_dt(&r.get::<_, String>(3)?),
        updated_at: parse_dt(&r.get::<_, String>(4)?),
        archived: r.get(5)?,
        main: r.get(6)?,
        folder: r.get(7)?,
        draft: r.get(8)?,
        origin: r.get(9)?,
    })
}

fn message_row(r: &Row<'_>) -> rusqlite::Result<ChatMessage> {
    let json = |at: usize| -> rusqlite::Result<String> { Ok(r.get::<_, Option<String>>(at)?.unwrap_or_else(|| "[]".into())) };
    let count = |at: usize| -> rusqlite::Result<u32> { Ok(r.get::<_, i64>(at)?.max(0) as u32) };
    Ok(ChatMessage {
        id: r.get(0)?,
        thread_id: Uuid::parse_str(&r.get::<_, String>(1)?).unwrap_or_default(),
        role: r.get(2)?,
        sender: r.get(3)?,
        content: r.get(4)?,
        slot_id: r.get(5)?,
        usage: TokenUsage { prompt_tokens: count(6)?, cached_prompt_tokens: count(7)?, completion_tokens: count(8)? },
        tool_trace: serde_json::from_str(&json(9)?).unwrap_or_default(),
        created_at: parse_dt(&r.get::<_, String>(10)?),
        attachments: serde_json::from_str(&json(11)?).unwrap_or_default(),
        reactions: serde_json::from_str(&json(12)?).unwrap_or_default(),
        notices: serde_json::from_str(&json(13)?).unwrap_or_default(),
        turn_id: r.get::<_, Option<String>>(14)?.and_then(|s| Uuid::parse_str(&s).ok()),
        stopped_early: r.get(15)?,
        detail: r.get::<_, Option<String>>(16)?.and_then(|d| serde_json::from_str(&d).ok()),
    })
}

fn json<T: Serialize>(value: &T) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| "[]".into())
}

/// Puts each turn's messages together, where its question was asked: a message that waited in the
/// queue is saved before the answer it waited for.
fn in_reading_order(messages: &mut [ChatMessage]) {
    let mut first = std::collections::HashMap::new();
    for m in messages.iter() {
        if let Some(turn) = m.turn_id {
            let at = first.entry(turn).or_insert(m.id);
            *at = m.id.min(*at);
        }
    }
    messages.sort_by_key(|m| (m.turn_id.map_or(m.id, |t| first[&t]), m.id));
}

fn insert_message(conn: &Connection, thread_id: Uuid, new: &NewMessage, at: DateTime<Utc>) -> Result<ChatMessage, ChatHubError> {
    let usage = new.usage.clone().unwrap_or(TokenUsage { prompt_tokens: 0, cached_prompt_tokens: 0, completion_tokens: 0 });
    conn.execute(
        "INSERT INTO chat_messages
         (thread_id, role, sender, content, slot_id, prompt_tokens, cached_tokens, completion_tokens, tool_trace_json, created_at,
          attachments_json, notices_json, turn_id, stopped_early, detail_json)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
        params![
            thread_id.to_string(),
            new.role,
            new.sender,
            new.content,
            new.slot_id,
            usage.prompt_tokens,
            usage.cached_prompt_tokens,
            usage.completion_tokens,
            (!new.tool_trace.is_empty()).then(|| json(&new.tool_trace)),
            at.to_rfc3339(),
            json(&new.attachments),
            json(&new.notices),
            new.turn_id.map(|t| t.to_string()),
            new.stopped_early,
            new.detail.as_ref().map(|d| d.to_string()),
        ],
    )?;
    Ok(ChatMessage {
        id: conn.last_insert_rowid(),
        thread_id,
        role: new.role.clone(),
        sender: new.sender.clone(),
        content: new.content.clone(),
        slot_id: new.slot_id.clone(),
        usage,
        tool_trace: new.tool_trace.clone(),
        created_at: at,
        attachments: new.attachments.clone(),
        reactions: Vec::new(),
        notices: new.notices.clone(),
        turn_id: new.turn_id,
        stopped_early: new.stopped_early,
        detail: new.detail.clone(),
    })
}

impl SqliteChatHub {
    // ---- chats ----

    /// The bot's Main chat; else its latest one; else a new Main chat.
    pub fn ensure_default_thread(&self, bot_id: &str) -> Result<ChatThread, ChatHubError> {
        let _ = self.get_bot(bot_id)?;
        let mut own: Vec<ChatThread> = self.list_threads(bot_id)?.into_iter().filter(|t| !t.archived && t.origin.is_none()).collect();
        if let Some(at) = own.iter().position(|t| t.main) {
            return Ok(own.swap_remove(at));
        }
        if !own.is_empty() {
            return Ok(own.swap_remove(0));
        }
        let thread = self.create_thread(bot_id, titles::UNTITLED.into())?;
        self.patch_thread(thread.thread_id, &ThreadPatch { main: Some(true), ..Default::default() })
    }

    pub fn create_thread(&self, bot_id: &str, title: String) -> Result<ChatThread, ChatHubError> {
        self.new_thread(bot_id, &title, None)
    }

    /// The bot's own chat for a schedule, a hand-off or a channel, made the first time.
    pub fn ensure_origin_thread(&self, bot_id: &str, origin_key: &str, title: &str) -> Result<ChatThread, ChatHubError> {
        let found = self.list_threads(bot_id)?.into_iter().find(|t| t.origin.as_deref() == Some(origin_key));
        match found {
            Some(thread) => Ok(thread),
            None => self.new_thread(bot_id, title, Some(origin_key)),
        }
    }

    fn new_thread(&self, bot_id: &str, title: &str, origin: Option<&str>) -> Result<ChatThread, ChatHubError> {
        let _ = self.get_bot(bot_id)?;
        let now = Utc::now().to_rfc3339();
        let thread_id = Uuid::new_v4();
        let title = title.trim();
        // A name the person gave stays; "New chat" gets one from the first words.
        let unnamed = title.is_empty() || matches!(title, titles::UNTITLED | "Main Thread" | "New Thread");
        self.ledger.lock().unwrap().connection().execute(
            "INSERT INTO chat_threads (thread_id, bot_id, title, created_at, updated_at, named, origin_key) VALUES (?1, ?2, ?3, ?4, ?4, ?5, ?6)",
            params![thread_id.to_string(), bot_id, if title.is_empty() { titles::UNTITLED } else { title }, now, !unnamed, origin],
        )?;
        self.get_thread(thread_id)
    }

    pub fn get_thread(&self, thread_id: Uuid) -> Result<ChatThread, ChatHubError> {
        let guard = self.ledger.lock().unwrap();
        guard
            .connection()
            .query_row(&format!("SELECT {THREAD_COLUMNS} FROM chat_threads WHERE thread_id = ?1"), params![thread_id.to_string()], thread_row)
            .optional()?
            .ok_or(ChatHubError::UnknownThread(thread_id))
    }

    pub fn list_threads(&self, bot_id: &str) -> Result<Vec<ChatThread>, ChatHubError> {
        let guard = self.ledger.lock().unwrap();
        let mut stmt = guard
            .connection()
            .prepare(&format!("SELECT {THREAD_COLUMNS} FROM chat_threads WHERE bot_id = ?1 ORDER BY updated_at DESC, rowid DESC"))?;
        let rows = stmt.query_map(params![bot_id], thread_row)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn patch_thread(&self, thread_id: Uuid, patch: &ThreadPatch) -> Result<ChatThread, ChatHubError> {
        let thread = self.get_thread(thread_id)?;
        let title = patch.title.as_deref().map(str::trim);
        if title == Some("") {
            return Err(ChatHubError::Refused("Give the chat a name.".into()));
        }
        {
            let mut guard = self.ledger.lock().unwrap();
            let tx = guard.connection_mut().transaction()?;
            let id = thread_id.to_string();
            if let Some(title) = title {
                let title: String = title.chars().take(200).collect();
                tx.execute("UPDATE chat_threads SET title = ?1, named = 1 WHERE thread_id = ?2", params![title, id])?;
            }
            if let Some(folder) = &patch.folder {
                let folder: String = folder.trim().chars().take(100).collect();
                tx.execute("UPDATE chat_threads SET folder = ?1 WHERE thread_id = ?2", params![folder, id])?;
            }
            if let Some(archived) = patch.archived {
                tx.execute(
                    "UPDATE chat_threads SET archived = ?1, is_main = CASE WHEN ?1 THEN 0 ELSE is_main END WHERE thread_id = ?2",
                    params![archived, id],
                )?;
            }
            if let Some(main) = patch.main {
                if main {
                    tx.execute("UPDATE chat_threads SET is_main = 0 WHERE bot_id = ?1", params![thread.bot_id])?;
                    tx.execute("UPDATE chat_threads SET archived = 0 WHERE thread_id = ?1", params![id])?;
                }
                tx.execute("UPDATE chat_threads SET is_main = ?1 WHERE thread_id = ?2", params![main, id])?;
            }
            tx.commit()?;
        }
        self.get_thread(thread_id)
    }

    /// Names a chat that the person has not named. False when they have.
    pub fn auto_name(&self, thread_id: Uuid, title: &str) -> Result<bool, ChatHubError> {
        let changed = self.ledger.lock().unwrap().connection().execute(
            "UPDATE chat_threads SET title = ?1 WHERE thread_id = ?2 AND named = 0",
            params![title, thread_id.to_string()],
        )?;
        Ok(changed > 0)
    }

    pub fn delete_thread(&self, thread_id: Uuid) -> Result<(), ChatHubError> {
        let gone = self.ledger.lock().unwrap().connection().execute("DELETE FROM chat_threads WHERE thread_id = ?1", params![thread_id.to_string()])?;
        if gone == 0 { Err(ChatHubError::UnknownThread(thread_id)) } else { Ok(()) }
    }

    /// A new chat with the words up to and including one message. The AI starts it afresh, shown
    /// those words.
    pub fn branch_thread(&self, thread_id: Uuid, message_id: i64) -> Result<ChatThread, ChatHubError> {
        let from = self.get_thread(thread_id)?;
        let all = self.list_messages(thread_id, usize::MAX)?;
        let end = all.iter().position(|m| m.id == message_id).ok_or(ChatHubError::UnknownMessage)?;
        let title: String = format!("{} (branch)", from.title.trim_end_matches(" (branch)"));
        let branch = self.new_thread(&from.bot_id, &title, None)?;
        {
            let mut guard = self.ledger.lock().unwrap();
            let tx = guard.connection_mut().transaction()?;
            let (summary, through): (Option<String>, i64) = tx.query_row(
                "SELECT summary, summary_through FROM chat_threads WHERE thread_id = ?1",
                params![thread_id.to_string()],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            let mut new_through = 0;
            for m in &all[..=end] {
                let copy = NewMessage {
                    role: m.role.clone(),
                    sender: m.sender.clone(),
                    content: m.content.clone(),
                    slot_id: m.slot_id.clone(),
                    usage: Some(m.usage.clone()),
                    tool_trace: m.tool_trace.clone(),
                    attachments: m.attachments.clone(),
                    notices: m.notices.clone(),
                    turn_id: None,
                    stopped_early: false,
                    detail: m.detail.clone(),
                };
                let saved = insert_message(&tx, branch.thread_id, &copy, m.created_at)?;
                if m.id <= through {
                    new_through = saved.id;
                }
            }
            // A summary that covers more than the branch holds would tell it the future.
            if summary.is_some() && all[..=end].iter().any(|m| m.id > through) {
                tx.execute(
                    "UPDATE chat_threads SET summary = ?1, summary_through = ?2 WHERE thread_id = ?3",
                    params![summary, new_through, branch.thread_id.to_string()],
                )?;
            }
            tx.execute("UPDATE chat_threads SET folder = ?1 WHERE thread_id = ?2", params![from.folder, branch.thread_id.to_string()])?;
            tx.commit()?;
        }
        self.get_thread(branch.thread_id)
    }

    pub fn set_draft(&self, thread_id: Uuid, text: &str) -> Result<(), ChatHubError> {
        if text.len() > MOST_DRAFT {
            return Err(ChatHubError::Refused("This text is too long to keep as a draft.".into()));
        }
        let kept = self
            .ledger
            .lock()
            .unwrap()
            .connection()
            .execute("UPDATE chat_threads SET draft = ?1 WHERE thread_id = ?2", params![text, thread_id.to_string()])?;
        if kept == 0 { Err(ChatHubError::UnknownThread(thread_id)) } else { Ok(()) }
    }

    /// Chats whose name or words hold `text`, newest first.
    pub fn search_chats(&self, text: &str, limit: usize) -> Result<Vec<ChatHit>, ChatHubError> {
        let text = text.trim();
        if text.is_empty() {
            return Ok(Vec::new());
        }
        let like = format!("%{}%", text.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_"));
        let guard = self.ledger.lock().unwrap();
        let mut stmt = guard.connection().prepare(
            "SELECT t.thread_id, t.bot_id, t.title, t.archived, NULL, NULL, t.title, t.updated_at AS at
               FROM chat_threads t WHERE t.title LIKE ?1 ESCAPE '\\'
             UNION ALL
             SELECT t.thread_id, t.bot_id, t.title, t.archived, m.id, m.role, m.content, m.created_at AS at
               FROM chat_messages m JOIN chat_threads t ON t.thread_id = m.thread_id
              WHERE m.content LIKE ?1 ESCAPE '\\'
             ORDER BY at DESC LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![like, limit as i64], |r| {
            Ok(ChatHit {
                thread_id: Uuid::parse_str(&r.get::<_, String>(0)?).unwrap_or_default(),
                bot_id: r.get(1)?,
                title: r.get(2)?,
                archived: r.get(3)?,
                message_id: r.get(4)?,
                role: r.get(5)?,
                snippet: snippet(&r.get::<_, String>(6)?, text),
                at: parse_dt(&r.get::<_, String>(7)?),
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    // ---- messages ----

    /// The newest `limit` messages, in reading order.
    pub fn list_messages(&self, thread_id: Uuid, limit: usize) -> Result<Vec<ChatMessage>, ChatHubError> {
        self.messages_after(thread_id, 0, limit)
    }

    /// The newest `limit` messages after one, in reading order.
    pub fn messages_after(&self, thread_id: Uuid, after: i64, limit: usize) -> Result<Vec<ChatMessage>, ChatHubError> {
        let guard = self.ledger.lock().unwrap();
        let mut stmt = guard
            .connection()
            .prepare(&format!("SELECT {MESSAGE_COLUMNS} FROM chat_messages WHERE thread_id = ?1 AND id > ?2 ORDER BY id DESC LIMIT ?3"))?;
        let limit = i64::try_from(limit).unwrap_or(i64::MAX);
        let rows = stmt.query_map(params![thread_id.to_string(), after, limit], message_row)?;
        let mut out: Vec<ChatMessage> = rows.collect::<Result<_, _>>()?;
        in_reading_order(&mut out);
        Ok(out)
    }

    pub fn get_message(&self, message_id: i64) -> Result<ChatMessage, ChatHubError> {
        let guard = self.ledger.lock().unwrap();
        guard
            .connection()
            .query_row(&format!("SELECT {MESSAGE_COLUMNS} FROM chat_messages WHERE id = ?1"), params![message_id], message_row)
            .optional()?
            .ok_or(ChatHubError::UnknownMessage)
    }

    pub fn add_message(&self, thread_id: Uuid, new: &NewMessage) -> Result<ChatMessage, ChatHubError> {
        let now = Utc::now();
        let guard = self.ledger.lock().unwrap();
        let saved = insert_message(guard.connection(), thread_id, new, now)?;
        guard
            .connection()
            .execute("UPDATE chat_threads SET updated_at = ?1 WHERE thread_id = ?2", params![now.to_rfc3339(), thread_id.to_string()])?;
        Ok(saved)
    }

    /// The newest thing that somebody said, notes left out.
    pub(crate) fn last_said(&self, thread_id: Uuid) -> Result<Option<ChatMessage>, ChatHubError> {
        let guard = self.ledger.lock().unwrap();
        let sql = format!("SELECT {MESSAGE_COLUMNS} FROM chat_messages WHERE thread_id = ?1 AND role IN ('user', 'assistant') ORDER BY id DESC LIMIT 1");
        Ok(guard.connection().query_row(&sql, params![thread_id.to_string()], message_row).optional()?)
    }

    pub(crate) fn delete_message(&self, message_id: i64) -> Result<(), ChatHubError> {
        self.ledger.lock().unwrap().connection().execute("DELETE FROM chat_messages WHERE id = ?1", params![message_id])?;
        Ok(())
    }

    /// Puts an emoji on a message, or takes it off. The bot hears of a new one with the next message.
    pub fn react(&self, message_id: i64, emoji: &str) -> Result<ChatMessage, ChatHubError> {
        let emoji = emoji.trim();
        if !is_emoji(emoji) {
            return Err(ChatHubError::Refused("That is not an emoji.".into()));
        }
        let message = self.get_message(message_id)?;
        let mut shown = message.reactions;
        {
            let guard = self.ledger.lock().unwrap();
            let conn = guard.connection();
            let untold: String = conn.query_row("SELECT untold_json FROM chat_messages WHERE id = ?1", params![message_id], |r| r.get(0))?;
            let mut untold: Vec<String> = serde_json::from_str(&untold).unwrap_or_default();
            if shown.iter().any(|e| e == emoji) {
                shown.retain(|e| e != emoji);
                untold.retain(|e| e != emoji);
            } else {
                if shown.len() >= MOST_REACTIONS {
                    return Err(ChatHubError::Refused(format!("A message keeps at most {MOST_REACTIONS} reactions.")));
                }
                shown.push(emoji.to_string());
                untold.push(emoji.to_string());
            }
            conn.execute(
                "UPDATE chat_messages SET reactions_json = ?1, untold_json = ?2 WHERE id = ?3",
                params![json(&shown), json(&untold), message_id],
            )?;
        }
        self.get_message(message_id)
    }

    /// The reactions the bot has not heard about, in words, now marked as told.
    pub(crate) fn tell_reactions(&self, thread_id: Uuid) -> Result<Vec<String>, ChatHubError> {
        let guard = self.ledger.lock().unwrap();
        let conn = guard.connection();
        let mut stmt = conn.prepare("SELECT role, content, untold_json FROM chat_messages WHERE thread_id = ?1 AND untold_json <> '[]' ORDER BY id")?;
        let rows = stmt.query_map(params![thread_id.to_string()], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?)))?;
        let mut told = Vec::new();
        for row in rows {
            let (role, content, untold) = row?;
            let emoji: Vec<String> = serde_json::from_str(&untold).unwrap_or_default();
            let whose = if role == "user" { "their own message" } else { "your message" };
            let start: String = content.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(60).collect();
            told.push(format!("{} on {whose} \"{start}\"", emoji.join(" ")));
        }
        conn.execute("UPDATE chat_messages SET untold_json = '[]' WHERE thread_id = ?1", params![thread_id.to_string()])?;
        Ok(told)
    }

    /// Every file attached in this chat.
    pub fn thread_assets(&self, thread_id: Uuid) -> Result<Vec<Uuid>, ChatHubError> {
        let guard = self.ledger.lock().unwrap();
        let mut stmt = guard.connection().prepare("SELECT attachments_json FROM chat_messages WHERE thread_id = ?1 AND attachments_json <> '[]'")?;
        let rows = stmt.query_map(params![thread_id.to_string()], |r| r.get::<_, String>(0))?;
        let mut out = Vec::new();
        for row in rows {
            let files: Vec<ChatAttachment> = serde_json::from_str(&row?).unwrap_or_default();
            out.extend(files.into_iter().map(|f| f.asset_id));
        }
        Ok(out)
    }
}

/// The part of `content` around the first place `text` is found.
fn snippet(content: &str, text: &str) -> String {
    let line = content.split_whitespace().collect::<Vec<_>>().join(" ");
    let at = line.to_ascii_lowercase().find(&text.to_ascii_lowercase()).unwrap_or(0);
    let before = line[..at].chars().count().saturating_sub(40);
    let piece: String = line.chars().skip(before).take(160).collect();
    let more = line.chars().count() > before + 160;
    format!("{}{piece}{}", if before > 0 { "…" } else { "" }, if more { "…" } else { "" })
}

/// One emoji: short, no letters or spaces, and at least one character outside plain text.
fn is_emoji(text: &str) -> bool {
    !text.is_empty()
        && text.chars().count() <= 12
        && !text.chars().any(|c| c.is_alphabetic() || c.is_whitespace() || c.is_control())
        && text.chars().any(|c| matches!(c as u32, 0x2190..=0x2BFF | 0x3030 | 0x303D | 0x3297 | 0x3299 | 0x1F000..=0x1FAFF) || c == '\u{20E3}')
}

#[cfg(test)]
mod tests {
    use super::*;
    use sql_ledger::SqlLedger;
    use std::sync::{Arc, Mutex};

    fn hub() -> SqliteChatHub {
        SqliteChatHub::new(Arc::new(Mutex::new(SqlLedger::open_in_memory().unwrap()))).unwrap()
    }

    fn say(hub: &SqliteChatHub, thread: Uuid, role: &str, content: &str, turn: Option<Uuid>) -> ChatMessage {
        hub.add_message(thread, &NewMessage { role: role.into(), content: content.into(), turn_id: turn, ..Default::default() }).unwrap()
    }

    fn words(messages: &[ChatMessage]) -> Vec<&str> {
        messages.iter().map(|m| m.content.as_str()).collect()
    }

    #[test]
    fn a_message_that_waited_reads_after_the_answer_it_waited_for() {
        let hub = hub();
        let chat = hub.ensure_default_thread("moxie").unwrap().thread_id;
        let (one, two) = (Some(Uuid::new_v4()), Some(Uuid::new_v4()));
        say(&hub, chat, "user", "old", None);
        say(&hub, chat, "user", "ask 1", one);
        say(&hub, chat, "user", "ask 2", two);
        say(&hub, chat, "assistant", "answer 1", one);
        say(&hub, chat, "assistant", "answer 2", two);
        assert_eq!(words(&hub.list_messages(chat, 100).unwrap()), ["old", "ask 1", "answer 1", "ask 2", "answer 2"]);
        assert_eq!(words(&hub.list_messages(chat, 2).unwrap()), ["answer 1", "answer 2"], "the newest, not the oldest");
    }

    #[test]
    fn a_branch_holds_the_words_up_to_there_and_no_later_summary() {
        let hub = hub();
        let chat = hub.create_thread("moxie", "Beans".into()).unwrap().thread_id;
        let ids: Vec<i64> = ["a", "b", "c", "d"].iter().map(|w| say(&hub, chat, "user", w, None).id).collect();
        hub.save_summary(chat, "a to c", ids[2]).unwrap();
        let early = hub.branch_thread(chat, ids[1]).unwrap();
        assert_eq!(words(&hub.list_messages(early.thread_id, 10).unwrap()), ["a", "b"]);
        assert_eq!(hub.summary(early.thread_id).unwrap(), None);
        let late = hub.branch_thread(chat, ids[3]).unwrap();
        let (summary, through) = hub.summary(late.thread_id).unwrap().unwrap();
        assert_eq!(summary, "a to c");
        assert_eq!(words(&hub.messages_after(late.thread_id, through, 10).unwrap()), ["d"]);
        assert!(matches!(hub.branch_thread(early.thread_id, ids[3]), Err(ChatHubError::UnknownMessage)));
    }

    #[test]
    fn chats_are_renamed_archived_filed_and_one_is_main() {
        let hub = hub();
        let first = hub.ensure_default_thread("moxie").unwrap();
        assert!(first.main && first.title == titles::UNTITLED);
        let second = hub.create_thread("moxie", "Mine".into()).unwrap();
        let patch = |id, p: ThreadPatch| hub.patch_thread(id, &p).unwrap();
        patch(second.thread_id, ThreadPatch { main: Some(true), folder: Some(" Work ".into()), ..Default::default() });
        assert!(!hub.get_thread(first.thread_id).unwrap().main);
        assert_eq!(hub.ensure_default_thread("moxie").unwrap().thread_id, second.thread_id);
        assert_eq!(hub.get_thread(second.thread_id).unwrap().folder, "Work");
        let archived = patch(second.thread_id, ThreadPatch { archived: Some(true), ..Default::default() });
        assert!(archived.archived && !archived.main);
        assert_eq!(hub.ensure_default_thread("moxie").unwrap().thread_id, first.thread_id);
        assert!(hub.auto_name(first.thread_id, "Beans").unwrap());
        patch(first.thread_id, ThreadPatch { title: Some("My name".into()), ..Default::default() });
        assert!(!hub.auto_name(first.thread_id, "Other").unwrap(), "a name the person gave stays");
        assert!(hub.patch_thread(first.thread_id, &ThreadPatch { title: Some(" ".into()), ..Default::default() }).is_err());
        hub.set_draft(first.thread_id, "half a tho").unwrap();
        assert_eq!(hub.get_thread(first.thread_id).unwrap().draft, "half a tho");
        hub.delete_thread(first.thread_id).unwrap();
        assert!(hub.get_thread(first.thread_id).is_err());
        let own = hub.ensure_origin_thread("moxie", "schedule:1", "Morning").unwrap();
        assert_eq!(hub.ensure_origin_thread("moxie", "schedule:1", "Morning").unwrap().thread_id, own.thread_id);
        assert_ne!(hub.ensure_default_thread("moxie").unwrap().thread_id, own.thread_id);
    }

    #[test]
    fn a_search_finds_words_in_every_chat_and_takes_signs_as_they_are() {
        let hub = hub();
        let chat = hub.create_thread("moxie", "Garden".into()).unwrap().thread_id;
        say(&hub, chat, "user", &format!("{} plant BEANS at 100% shade", "far ".repeat(30)), None);
        say(&hub, chat, "user", "nothing here", None);
        let found = hub.search_chats("beans", 10).unwrap();
        assert_eq!(found.len(), 1);
        assert!(found[0].snippet.starts_with('…') && found[0].snippet.contains("BEANS"));
        assert_eq!(hub.search_chats("100%", 10).unwrap().len(), 1);
        assert!(hub.search_chats("%", 10).unwrap().len() == 1 && hub.search_chats("  ", 10).unwrap().is_empty());
        assert_eq!(hub.search_chats("garden", 10).unwrap()[0].message_id, None);
    }

    #[test]
    fn a_reaction_goes_on_and_off_and_is_told_once() {
        let hub = hub();
        let chat = hub.create_thread("moxie", "x".into()).unwrap().thread_id;
        let m = say(&hub, chat, "assistant", "Done.", None);
        assert_eq!(hub.react(m.id, "👍").unwrap().reactions, ["👍"]);
        assert!(hub.react(m.id, "❤️").is_ok() && hub.react(m.id, "ok").is_err() && hub.react(m.id, "<b>").is_err());
        assert_eq!(hub.react(m.id, "👍").unwrap().reactions, ["❤️"]);
        assert_eq!(hub.tell_reactions(chat).unwrap(), ["❤️ on your message \"Done.\""]);
        assert!(hub.tell_reactions(chat).unwrap().is_empty());
    }
}
