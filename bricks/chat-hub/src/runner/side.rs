//! The small work beside turns: names, summaries, `/context` and `/compact`.
//!
//! A one-off question has no tools, no files in reach and nobody to say yes. It goes to the bot's
//! own AI and to no fallback, so a chat with an AI on this computer stays on this computer.

use std::sync::Arc;
use std::time::Duration;

use context_fit::Fit;
use engine_port::{ApprovalMode, EngineMessage, EngineSession, EngineTurn, TurnLinks};
use serde::Serialize;
use serde_json::{Value, json};
use tokio::sync::watch;
use uuid::Uuid;

use super::{TurnRunner, refused};
use crate::queue::QueuedTurn;
use crate::{BotProfile, ChatHubError, titles};

/// Messages at the end of a chat that `/compact` leaves whole.
const KEPT_WHOLE: usize = 4;

/// Whose AI is asked, and which one.
pub(crate) struct Asked<'a> {
    pub bot: &'a BotProfile,
    pub engine_id: &'a str,
    pub model: &'a str,
    /// Small work, for the AI's small model where it has one.
    pub small: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ContextView {
    pub used_tokens: u64,
    pub limit_tokens: Option<u64>,
    pub percent: Option<u32>,
    /// The AI did not say: guessed from the length.
    pub estimated: bool,
    pub parts: Value,
    pub summarised: bool,
    pub busy: bool,
}

impl TurnRunner {
    /// Asks an AI one thing, with nothing in its reach.
    pub(crate) async fn ask_bare(&self, asked: &Asked<'_>, system: String, messages: Vec<EngineMessage>, patience: Duration) -> Result<String, String> {
        let Asked { bot, engine_id, model, small } = *asked;
        let traits = self.links.engine.traits(engine_id);
        if !traits.answers_bare {
            return Err(format!("{} can't be asked without its tools", traits.name));
        }
        // An empty folder of Catbot's own, never the bot's.
        let nowhere = self.settings.home.join("one-off");
        std::fs::create_dir_all(&nowhere).map_err(|e| e.to_string())?;
        let mut turn = EngineTurn::new(Uuid::new_v4(), &bot.bot_id, nowhere);
        turn.model = traits.small_model.clone().filter(|_| small).unwrap_or_else(|| model.into());
        turn.bare = true;
        turn.mode = ApprovalMode::Plan;
        turn.instructions = system;
        turn.messages = messages;
        turn.max_context = self.window_for(bot, &traits);
        let (_stop, cancel) = watch::channel(false);
        let answer = tokio::time::timeout(patience, self.links.engine.run(engine_id, turn, &[], TurnLinks::quiet(cancel)))
            .await
            .map_err(|_| format!("{} took too long", traits.name))?
            .map_err(|e| e.message)?;
        let text = answer.outcome.text;
        let text = match (text.find("<think>"), text.find("</think>")) {
            (Some(_), Some(end)) => text[end + "</think>".len()..].trim().to_string(),
            _ => text.trim().to_string(),
        };
        if text.is_empty() { Err(format!("{} wrote nothing", traits.name)) } else { Ok(text) }
    }

    /// One question from another brick, counted as this bot's: no tools, no files, no fallback.
    pub async fn ask_once(&self, bot_id: &str, engine_id: &str, system: &str, question: &str, patience: Duration) -> Result<String, String> {
        let bot = self.hub.get_bot(bot_id).map_err(|e| e.to_string())?;
        let model = self.model_for(&bot, engine_id, None);
        let asked = Asked { bot: &bot, engine_id, model: &model, small: false };
        self.ask_bare(&asked, system.into(), vec![EngineMessage::user(question)], patience).await
    }

    /// A better name than the first words, after a new chat's first turn.
    pub(crate) async fn name_chat(&self, turn: &QueuedTurn) {
        let (Ok(bot), Ok(mut messages)) = (self.hub.get_bot(&turn.bot_id), self.hub.list_messages(turn.thread_id, 20)) else { return };
        messages.retain(|m| m.role != "note");
        let [first, _] = &messages[..] else { return };
        if first.role != "user" || first.content.trim().is_empty() {
            return;
        }
        // Only a chat that still has the name Catbot gave it.
        if self.hub.get_thread(turn.thread_id).map_or(true, |t| t.title != titles::from_message(&first.content)) {
            return;
        }
        let engine_id = turn.engine_id.clone().unwrap_or_else(|| bot.engine_id.clone());
        let model = self.model_for(&bot, &engine_id, turn.model.as_deref());
        let ask = vec![EngineMessage::user(titles::prompt(&first.content))];
        let said = self.ask_bare(&Asked { bot: &bot, engine_id: &engine_id, model: &model, small: true }, titles::NAMER.into(), ask, Duration::from_secs(60)).await;
        if let Some(name) = said.ok().and_then(|s| titles::clean(&s))
            && self.hub.auto_name(turn.thread_id, &name).unwrap_or(false)
        {
            self.thread_changed(turn.thread_id, &bot.bot_id);
        }
    }

    /// How full the chat is.
    pub fn context(&self, thread_id: Uuid) -> Result<ContextView, ChatHubError> {
        let thread = self.hub.get_thread(thread_id)?;
        let bot = self.hub.get_bot(&thread.bot_id)?;
        let traits = self.links.engine.traits(&bot.engine_id);
        let summary = self.hub.summary(thread_id)?;
        let after = summary.as_ref().map_or(0, |(_, through)| *through);
        let mut messages = self.hub.messages_after(thread_id, after, 200)?;
        messages.retain(|m| m.role != "note");
        // About four characters a token.
        let guess = |bytes: usize| (bytes / 4) as u64;
        let ctx = self.context_for(&bot, thread_id, Uuid::nil());
        let instructions = guess(bot.instructions.len() + self.links.host.instructions(&bot, &ctx, traits.runs_tools_itself).len());
        let chat = guess(messages.iter().map(|m| m.content.len()).sum());
        let summary_size = guess(summary.as_ref().map_or(0, |(s, _)| s.len()));
        let reading = self.hub.reading(thread_id)?.filter(|r| r.engine_id == bot.engine_id);
        let used = reading.as_ref().map_or(instructions + chat + summary_size, |r| u64::from(r.used));
        let limit = reading.as_ref().and_then(|r| r.limit).or_else(|| self.window_for(&bot, &traits)).map(u64::from);
        Ok(ContextView {
            used_tokens: used,
            limit_tokens: limit,
            percent: limit.filter(|l| *l > 0).map(|l| (used * 100 / l).min(100) as u32),
            estimated: reading.is_none(),
            parts: json!({ "instructions": instructions, "summary": summary_size, "messages": chat }),
            summarised: summary.is_some(),
            busy: self.busy(thread_id),
        })
    }

    /// Summarises the older part of a chat, in the background. Messages sent meanwhile wait.
    pub fn compact(self: &Arc<Self>, thread_id: Uuid) -> Result<(), ChatHubError> {
        let thread = self.hub.get_thread(thread_id)?;
        let bot = self.hub.get_bot(&thread.bot_id)?;
        let work = Uuid::new_v4();
        let mut cancel = {
            let mut running = self.running();
            if running.contains_key(&thread_id) {
                return Err(refused("The bot is working here. Compact the chat when it is done."));
            }
            let entry = self.new_running(work, thread_id, &bot.bot_id, None, true);
            let cancel = entry.cancel.subscribe();
            running.insert(thread_id, entry);
            cancel
        };
        self.thread_changed(thread_id, &bot.bot_id);
        let me = Arc::clone(self);
        tokio::spawn(async move {
            let (runner, who) = (Arc::clone(&me), bot.clone());
            let work = tokio::spawn(async move { runner.compact_now(&who, thread_id, None).await });
            let abort = work.abort_handle();
            let done = tokio::select! {
                done = work => done.unwrap_or_else(|_| Err("something went wrong inside Catbot".into())),
                _ = cancel.wait_for(|stop| *stop) => {
                    abort.abort();
                    Err("it was stopped".into())
                }
            };
            me.running().remove(&thread_id);
            let error = done.err().map(|why| format!("This chat could not be compacted: {why}."));
            me.publish("thread.compacted", json!({ "thread_id": thread_id, "bot_id": bot.bot_id, "ok": error.is_none(), "error": error }));
            me.thread_changed(thread_id, &bot.bot_id);
            me.idle.notify_waiters();
            me.pump(thread_id);
        });
        Ok(())
    }

    /// Summarises the chat up to its last few messages. `turn`: the turn that asked, left out.
    pub(crate) async fn compact_now(&self, bot: &BotProfile, thread_id: Uuid, turn: Option<Uuid>) -> Result<String, String> {
        let wrong = |e: ChatHubError| e.to_string();
        let traits = self.links.engine.traits(&bot.engine_id);
        let model = self.model_for(bot, &bot.engine_id, None);
        let earlier = self.hub.summary(thread_id).map_err(wrong)?;
        let after = earlier.as_ref().map_or(0, |(_, through)| *through);
        let waiting: Vec<Uuid> = self.hub.queue().map_err(wrong)?.into_iter().map(|t| t.turn_id).collect();
        let mut messages = self.hub.messages_after(thread_id, after, 2_000).map_err(wrong)?;
        messages.retain(|m| m.turn_id.is_none_or(|t| Some(t) != turn && !waiting.contains(&t)) && matches!(m.role.as_str(), "user" | "assistant"));
        if messages.is_empty() {
            return Err("there is nothing new to summarise".into());
        }
        // A program that can shorten the conversation it keeps knows more of it than Catbot does.
        let kept = traits.compacts_itself && self.hub.session(thread_id, &bot.engine_id).map_err(wrong)?.is_some();
        if kept || !traits.answers_bare {
            return self.compact_by_program(bot, &traits.name, traits.compacts_itself, thread_id, &model).await;
        }
        let end = if messages.len() > KEPT_WHOLE + 2 { messages.len() - KEPT_WHOLE } else { messages.len() };
        // Never past a message that stays whole: a waiting message is saved before older answers.
        let next = messages[end..].iter().map(|m| m.id).min().unwrap_or(i64::MAX);
        let Some(through) = messages[..end].iter().map(|m| m.id).filter(|id| *id < next).max() else {
            return Err("there is nothing new to summarise".into());
        };
        let mut older: Vec<Value> = Vec::new();
        if let Some((text, _)) = &earlier {
            older.push(json!({ "role": "user", "content": format!("[Summary of what came before]\n{text}") }));
        }
        older.extend(messages[..end].iter().map(|m| json!({ "role": m.role, "content": m.content })));
        let fit = Fit::new(u64::from(self.window_for(bot, &traits).unwrap_or(super::turn::CLOUD_WINDOW)));
        let summary = self.summarise(&Asked { bot, engine_id: &bot.engine_id, model: &model, small: true }, &fit, &older, (fit.window / 8).clamp(256, 2048)).await?;
        self.hub.save_summary(thread_id, &summary, through).map_err(wrong)?;
        Ok(format!("Compacted: {} carries on from a summary of the older part of this chat.", bot.name))
    }

    /// The program's own `/compact` on the conversation it keeps.
    async fn compact_by_program(&self, bot: &BotProfile, name: &str, can: bool, thread_id: Uuid, model: &str) -> Result<String, String> {
        let kept = self.hub.session(thread_id, &bot.engine_id).map_err(|e| e.to_string())?;
        let (Some((session_id, through)), true) = (kept, can) else {
            return Err(format!("{name} keeps its own memory of the chat and shortens it by itself"));
        };
        let ctx = self.context_for(bot, thread_id, Uuid::new_v4());
        let mut turn = EngineTurn::new(ctx.turn_id, &bot.bot_id, &ctx.workspace_dir);
        turn.model = model.into();
        turn.mode = ApprovalMode::Plan;
        turn.messages = vec![EngineMessage::user("/compact")];
        turn.session = Some(EngineSession { engine_id: bot.engine_id.clone(), id: session_id });
        let (_stop, cancel) = watch::channel(false);
        let done = tokio::time::timeout(Duration::from_secs(300), self.links.engine.run(&bot.engine_id, turn, &[], TurnLinks::quiet(cancel)))
            .await
            .map_err(|_| format!("{name} took more than five minutes"))?
            .map_err(|e| e.message)?;
        if let Some(session) = done.outcome.session {
            self.hub.save_session(thread_id, &session.engine_id, &session.id, through).map_err(|e| e.to_string())?;
        }
        self.hub.save_reading(thread_id, None).map_err(|e| e.to_string())?;
        Ok(format!("Compacted: {name} summarised this chat for {}, who carries on from that.", bot.name))
    }
}
