//! One turn, from the message to the end of the answer.

use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use context_fit::{Fit, request_bytes, too_long};
use engine_port::{ApprovalMode, EngineFailure, EngineSession, EngineToolCall, EngineTurn, EngineUsage, FailureKind, Steering, TurnLinks};
use serde_json::{Value, json};
use tokio::sync::watch;
use turn_port::{ToolContext, ToolOutput, ToolProviderPort, TurnEvent, TurnObserver};
use uuid::Uuid;
use workspace_tools::checkpoints::Checkpoints;

use super::live::Live;
use super::room::Room;
use super::side::Asked;
use super::{Said, TurnRunner, history};
use crate::links::EngineTraits;
use crate::queue::{ContextReading, QueuedTurn};
use crate::threads::ChatAttachment;
use crate::turn_changes::snapshot;
use crate::BotProfile;

/// How many rounds of tool calls an online AI may take. One on this computer has no limit: it
/// runs until it is done or the person presses Stop.
const MOST_ROUNDS: usize = 40;
/// How many times one answer that was cut short is carried on, and how many times a model that
/// stops in the middle of its task is asked to go on. No limit on this computer.
const MOST_CONTINUES: usize = 3;
const MOST_NUDGES: usize = 3;
/// How many times a step that failed before anything came is tried again, for an online AI.
const MOST_RETRIES: u32 = 2;
const CARRY_ON: &str = "Your last answer was cut off. Carry on exactly where it stopped, mid-sentence if need be, without repeating \
                        anything and without saying that you're carrying on.";
const NUDGE: &str = "You stopped without calling a tool, but the task isn't finished: your last message said what you'd do next. \
                     Do it now by calling the tool. If the task is in fact finished, or you need the person, say so plainly instead.";
/// What an online AI holds, where nobody says: a safe size for today's models.
pub(crate) const CLOUD_WINDOW: u32 = 128_000;
/// A model that holds no more than this gets the tools on demand.
const SHORT_MEMORY: u32 = 32_768;
/// How long an AI has to end by itself after Stop.
const STOP_PATIENCE: Duration = Duration::from_secs(5);
const MOST_PREVIEW: usize = 500;

/// How a turn ended. Its words, steps and notices are in [`Live`].
#[derive(Debug, Default)]
pub(crate) struct Ended {
    pub stopped: bool,
    pub error: Option<String>,
    pub engine_id: String,
    pub model: String,
    pub usage: EngineUsage,
    pub attachments: Vec<ChatAttachment>,
    pub session: Option<EngineSession>,
}

impl Ended {
    pub fn failed(why: impl Into<String>) -> Self {
        Self { error: Some(why.into()), ..Self::default() }
    }
}

/// The running turn's lines, copied from [`super::Running`].
struct Lines {
    cancel: watch::Receiver<bool>,
    live: Arc<Live>,
    said: Arc<Mutex<Said>>,
    steering: Steering,
    by_program: Arc<std::sync::atomic::AtomicBool>,
}

impl Lines {
    fn stopped(&self) -> bool {
        *self.cancel.borrow()
    }

    /// Runs `work` unless the turn is stopped first.
    async fn or_stop<T>(&self, work: impl Future<Output = T>) -> Option<T> {
        let mut cancel = self.cancel.clone();
        tokio::select! {
            done = work => Some(done),
            _ = async { if cancel.wait_for(|stop| *stop).await.is_err() { std::future::pending::<()>().await } } => None,
        }
    }

    /// What the person said meanwhile. With `last`, nothing more is taken once there is nothing.
    fn take_said(&self, last: bool) -> Vec<String> {
        let mut said = self.said.lock().unwrap_or_else(|e| e.into_inner());
        if last && said.words.is_empty() {
            said.closed = true;
        }
        std::mem::take(&mut said.words)
    }
}

impl TurnRunner {
    pub(crate) fn window_for(&self, bot: &BotProfile, traits: &EngineTraits) -> Option<u32> {
        if traits.local { Some(bot.context_tokens.unwrap_or(self.settings.local_window).max(2_048)) } else { traits.window }
    }

    pub(crate) fn model_for(&self, bot: &BotProfile, engine_id: &str, given: Option<&str>) -> String {
        let own = || {
            // The bot's model belongs to the bot's AI, not to another one picked for a message.
            (engine_id == bot.engine_id)
                .then(|| bot.model.clone().or_else(|| bot.default_slot_id.as_deref().and_then(|s| s.strip_prefix("ollama:")).map(str::to_string)))
                .flatten()
        };
        given.map(str::to_string).or_else(own).unwrap_or_default()
    }

    /// The bot's folder: its own, or one that Catbot keeps for it.
    pub fn workspace_of(&self, bot: &BotProfile) -> PathBuf {
        let own = bot.workspace_dir.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(PathBuf::from);
        own.unwrap_or_else(|| self.settings.home.join("bots").join(&bot.bot_id))
    }

    pub(crate) fn context_for(&self, bot: &BotProfile, thread_id: Uuid, turn_id: Uuid) -> ToolContext {
        ToolContext {
            bot_id: bot.bot_id.clone(),
            thread_id: Some(thread_id),
            turn_id,
            approval_mode: bot.approval_mode.clone(),
            workspace_dir: self.workspace_of(bot),
        }
    }

    pub(crate) async fn run_one(self: &Arc<Self>, turn: &QueuedTurn) -> Ended {
        let lines = {
            let running = self.running();
            let Some(r) = running.get(&turn.thread_id) else { return Ended::failed("This turn is gone.") };
            Lines {
                cancel: r.cancel.subscribe(),
                live: r.live.clone(),
                said: r.said.clone(),
                steering: r.steering.clone(),
                by_program: r.by_program.clone(),
            }
        };
        let (bot, words) = match (self.hub.get_bot(&turn.bot_id), self.hub.get_message(turn.message_id)) {
            (Ok(bot), Ok(message)) => (bot, message.content),
            (Err(e), _) | (_, Err(e)) => return Ended::failed(e.to_string()),
        };
        match words.trim() {
            "/compact" => return self.compact_as_turn(&bot, turn, &lines).await,
            "/context" => return self.context_as_turn(turn, &lines),
            _ => {}
        }
        let ctx = self.context_for(&bot, turn.thread_id, turn.turn_id);
        // Only Catbot's own folder for the bot is made; a person's folder that is gone stays gone.
        if ctx.workspace_dir.starts_with(&self.settings.home) {
            let _ = std::fs::create_dir_all(&ctx.workspace_dir);
        }
        if !ctx.workspace_dir.is_dir() {
            return Ended::failed(format!("The bot's folder {} is not there. Pick another folder in the bot's settings.", ctx.workspace_dir.display()));
        }
        // The folder as it was, to show and undo what the turn changes.
        let checkpoints = Checkpoints::new(&self.settings.home.join("checkpoints"), &ctx.workspace_dir).ok();
        let before = snapshot(checkpoints.clone(), "before a turn").await;
        let mut ended = Ended::default();
        // Boxed: a turn's state is large.
        Box::pin(self.converse(&bot, turn, &ctx, &lines, &mut ended)).await;
        if let (Some(points), Some(before)) = (checkpoints, before) {
            self.hub.record_turn_changes(turn.thread_id, turn.turn_id, &bot.bot_id, &ctx.workspace_dir, points, before).await;
        }
        ended
    }

    async fn compact_as_turn(&self, bot: &BotProfile, turn: &QueuedTurn, lines: &Lines) -> Ended {
        match lines.or_stop(self.compact_now(bot, turn.thread_id, Some(turn.turn_id))).await {
            None => Ended { stopped: true, ..Ended::default() },
            Some(done) => {
                let words = done.unwrap_or_else(|why| format!("This chat could not be compacted: {why}."));
                lines.live.on_event(TurnEvent::Text { delta: words });
                Ended::default()
            }
        }
    }

    fn context_as_turn(&self, turn: &QueuedTurn, lines: &Lines) -> Ended {
        let words = match self.context(turn.thread_id) {
            Err(e) => return Ended::failed(e.to_string()),
            Ok(view) => {
                let about = if view.estimated { "about " } else { "" };
                match (view.limit_tokens, view.percent) {
                    (Some(limit), Some(percent)) => format!("This chat uses {about}{} of {limit} tokens ({percent}%).", view.used_tokens),
                    _ => format!("This chat uses {about}{} tokens.", view.used_tokens),
                }
            }
        };
        lines.live.on_event(TurnEvent::Text { delta: words });
        Ended::default()
    }

    fn system_prompt(&self, bot: &BotProfile, ctx: &ToolContext, traits: &EngineTraits) -> String {
        let mut text = match bot.instructions.trim() {
            "" => format!("You are {}, one of Catbot's bots.", bot.name),
            own => own.to_string(),
        };
        text.push_str(&format!("\n\nYour working folder is {}.", ctx.workspace_dir.display()));
        if !traits.runs_tools_itself {
            text.push_str(
                " You work through Catbot's tools. Use them rather than guessing about files. Changes and commands may need the \
                 person's approval; if one is refused, don't try another way to do the same thing: say what you wanted and why. \
                 Keep replies to the person plain and short.",
            );
        }
        text.push_str(&self.links.host.instructions(bot, ctx, traits.runs_tools_itself));
        text
    }

    /// Asks the AI, runs the tools it calls, and asks again, until it answers without any.
    async fn converse(&self, bot: &BotProfile, turn: &QueuedTurn, ctx: &ToolContext, lines: &Lines, ended: &mut Ended) {
        let live = &lines.live;
        let mut engine_id = turn.engine_id.clone().unwrap_or_else(|| bot.engine_id.clone());
        let mut model = self.model_for(bot, &engine_id, turn.model.as_deref());
        let mut traits = self.links.engine.traits(&engine_id);
        let past = match history::read(&self.hub, &*self.links.host, turn) {
            Ok(past) => past,
            Err(e) => {
                ended.error = Some(e.to_string());
                return;
            }
        };
        let mut images = past.images;
        let mut messages = vec![json!({ "role": "system", "content": self.system_prompt(bot, ctx, &traits) })];
        messages.extend(past.messages);
        let mut session = self.session_for(turn, &engine_id, past.newest_before);
        let door = self.links.host.open_door(ctx);
        let folders = self.links.host.folders(bot, ctx);
        let window = |traits: &EngineTraits| self.window_for(bot, traits);
        let mut room = Room { fit: Fit::new(u64::from(window(&traits).unwrap_or(CLOUD_WINDOW))), history_end: messages.len(), ids: past.ids };

        // The answer so far when it was cut short and is being carried on.
        let mut carried = String::new();
        let (mut continues, mut nudges, mut refits, mut rounds) = (0, 0, 0, 0);
        let mut failed: u32 = 0;
        let mut call_ids = std::collections::HashSet::new();
        loop {
            ended.engine_id = engine_id.clone();
            ended.model = model.clone();
            if lines.stopped() {
                ended.stopped = true;
                return;
            }
            if !traits.local && !traits.runs_tools_itself && rounds >= MOST_ROUNDS {
                ended.error = Some(format!("The bot took more than {MOST_ROUNDS} rounds of tool calls, so Catbot stopped it here. Press Continue to let it go on."));
                return;
            }
            rounds += 1;
            lines.by_program.store(traits.runs_tools_itself, Ordering::SeqCst);
            for words in lines.take_said(false) {
                messages.push(json!({ "role": "user", "content": words }));
            }
            let short = traits.local && window(&traits).is_some_and(|w| w <= SHORT_MEMORY);
            let provider = if short { &self.links.tools_on_demand } else { &self.links.tools };
            let tools = provider.tools(ctx).await;
            let tools_json = json!(tools);
            if !traits.runs_tools_itself {
                let asked = Asked { bot, engine_id: &engine_id, model: &model };
                match lines.or_stop(self.make_room(&asked, &mut messages, &tools_json, &mut room, live)).await {
                    None => continue,
                    Some(Err(why)) => {
                        ended.error = Some(why);
                        return;
                    }
                    Some(Ok(Some((summary, through)))) => {
                        // Never past this turn's own message or one that waits behind it.
                        let _ = self.hub.save_summary(turn.thread_id, &summary, through.min(turn.message_id - 1));
                    }
                    Some(Ok(None)) => {}
                }
            }
            if carried.is_empty() {
                live.paragraph();
            }
            let (text_at, tools_at) = (live.text_len(), live.taken().1.len());
            let step = EngineTurn {
                turn_id: turn.turn_id,
                thread_id: Some(turn.thread_id),
                bot_id: bot.bot_id.clone(),
                model: model.clone(),
                effort: bot.effort.clone(),
                mode: ApprovalMode::parse(&bot.approval_mode),
                instructions: messages[0]["content"].as_str().unwrap_or_default().to_string(),
                messages: history::to_engine(&messages[1..]),
                images: images.clone(),
                tools,
                tools_door: door.as_ref().map(|d| d.door()),
                folders: folders.clone(),
                session: session.clone(),
                max_tokens: None,
                max_context: window(&traits).filter(|_| traits.local),
            };
            let links = TurnLinks {
                observer: live.clone(),
                asks: self.links.asks.clone(),
                cancel: lines.cancel.clone(),
                steering: lines.steering.clone(),
            };
            let mut run = self.links.engine.run(&engine_id, step, &bot.backups, links);
            let result = match lines.or_stop(&mut run).await {
                Some(result) => result,
                None => tokio::time::timeout(STOP_PATIENCE, &mut run).await.unwrap_or_else(|_| Err(EngineFailure::cancelled())),
            };
            drop(run);
            let answer = match result {
                Ok(answer) => answer,
                Err(_) if lines.stopped() => {
                    ended.stopped = true;
                    return;
                }
                Err(mut failure) => {
                    if too_long(&failure.message).is_some() {
                        failure.kind = FailureKind::TooLong;
                    }
                    let partial = live.text_from(text_at);
                    let nothing_done = live.taken().1.len() == tools_at;
                    if failure.kind == FailureKind::TooLong && !traits.runs_tools_itself && refits < 2 {
                        refits += 1;
                        room.fit = match too_long(&failure.message).flatten() {
                            Some(holds) => Fit { window: holds.min(room.fit.window), per_token: room.fit.per_token },
                            // It didn't say how much it holds: the guess of bytes per token was too high.
                            None => Fit { window: room.fit.window * 3 / 4, per_token: (room.fit.per_token * 0.75).max(2.0) },
                        };
                        continue;
                    }
                    if !images.is_empty() && partial.is_empty() && failure.kind == FailureKind::Failed && refuses_pictures(&failure.message) {
                        images.clear();
                        live.notice("This AI reads only text, so the picture was left out.");
                        if let Some(last) = messages.iter_mut().rev().find(|m| m["role"] == "user") {
                            let words = last["content"].as_str().unwrap_or_default().to_string();
                            last["content"] = json!(format!("{words}\n\n[You can't see the attached picture: this AI reads only text. Say so if it matters.]"));
                        }
                        continue;
                    }
                    // An old conversation that the AI turns down at once goes again in a fresh one.
                    let elsewhere = matches!(failure.kind, FailureKind::Limit | FailureKind::NotInstalled | FailureKind::NotSignedIn | FailureKind::Unavailable);
                    if session.is_some() && partial.trim().is_empty() && nothing_done && !elsewhere {
                        session = None;
                        live.notice("The AI could not go on with its old conversation, so it started a fresh one with what was said here.");
                        continue;
                    }
                    if failure.kind == FailureKind::Broken && !partial.trim().is_empty() && !traits.runs_tools_itself && (traits.local || continues < MOST_CONTINUES) {
                        continues += 1;
                        carry_on(&mut messages, &mut carried, &partial);
                        continue;
                    }
                    let passing = matches!(failure.kind, FailureKind::Unavailable | FailureKind::Broken) && partial.trim().is_empty() && nothing_done;
                    let most = if traits.local { self.settings.local_tries } else { Some(MOST_RETRIES) };
                    if passing && most.is_none_or(|most| failed < most) {
                        failed += 1;
                        let wait = self.wait_before(failed);
                        let of = most.map(|m| format!(" of {m}")).unwrap_or_default();
                        live.notice(format!("{} Trying again in {} seconds (try {failed}{of}).", sentence(&failure.message), wait.as_secs().max(1)));
                        let _ = lines.or_stop(tokio::time::sleep(wait)).await;
                        continue;
                    }
                    let mut why = sentence(&failure.message);
                    if let Some(lifts) = failure.lifts_at {
                        why.push_str(&format!(" It lifts at {}.", lifts.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M")));
                    }
                    if failure.kind == FailureKind::TooLong {
                        why.push_str(" Type /compact to have the chat summed up, or start a new chat.");
                    }
                    ended.error = Some(why);
                    return;
                }
            };
            failed = 0;
            let mut outcome = answer.outcome;
            if answer.engine_id != engine_id && !answer.engine_id.is_empty() {
                // A fallback took over; it keeps the rest of the turn.
                engine_id = answer.engine_id;
                model = outcome.model.clone();
                traits = self.links.engine.traits(&engine_id);
                session = None;
                room.fit.window = u64::from(window(&traits).unwrap_or(CLOUD_WINDOW));
            }
            if live.text_len() == text_at && !outcome.text.is_empty() {
                live.on_event(TurnEvent::Text { delta: outcome.text.clone() });
            }
            ended.usage.add(outcome.usage);
            ended.engine_id = engine_id.clone();
            ended.model = if outcome.model.is_empty() { model.clone() } else { outcome.model.clone() };
            if !traits.runs_tools_itself && !outcome.usage.estimated {
                room.fit.learn(request_bytes(&messages, &tools_json), u64::from(outcome.usage.prompt_tokens));
            }
            let used = outcome.context.used_tokens.or_else(|| (!traits.runs_tools_itself && !outcome.usage.estimated).then_some(outcome.usage.prompt_tokens));
            if let Some(used) = used.filter(|u| *u > 0) {
                let limit = outcome.context.limit_tokens.or_else(|| window(&traits));
                let _ = self.hub.save_reading(turn.thread_id, Some(&ContextReading { used, limit, engine_id: engine_id.clone(), model: ended.model.clone() }));
            }
            let _ = self.hub.save_partial(turn.turn_id, &live.text());
            if traits.runs_tools_itself {
                ended.session = outcome.session.take();
                if let Some(door) = &door {
                    self.attach(door.take_assets(), ended);
                }
                // Words said before the program could take them.
                let words = lines.take_said(true);
                if words.is_empty() {
                    return;
                }
                session = ended.session.clone();
                messages.push(json!({ "role": "assistant", "content": outcome.text }));
                messages.extend(words.into_iter().map(|w| json!({ "role": "user", "content": w })));
                continue;
            }

            let mut calls = std::mem::take(&mut outcome.tool_calls);
            if calls.is_empty()
                && let Some((name, arguments)) = written_tool_call(&outcome.text)
            {
                calls.push(EngineToolCall { id: String::new(), name, arguments });
            }
            // Some AIs give no ids, or the same ones each round.
            for (i, call) in calls.iter_mut().enumerate() {
                if call.id.is_empty() || !call_ids.insert(call.id.clone()) {
                    call.id = format!("call-{rounds}-{i}");
                    call_ids.insert(call.id.clone());
                }
            }
            let cut = matches!(outcome.stop_reason.as_deref(), Some("length" | "max_tokens" | "max_output_tokens"));
            if calls.is_empty() && cut && !outcome.text.trim().is_empty() && (traits.local || continues < MOST_CONTINUES) {
                continues += 1;
                carry_on(&mut messages, &mut carried, &outcome.text);
                continue;
            }
            let mut text = outcome.text;
            if !carried.is_empty() {
                // The part that was cut and the ask to go on make way for the whole answer.
                messages.truncate(messages.len() - 2);
                text = std::mem::take(&mut carried) + &text;
                continues = 0;
            }
            if calls.is_empty() {
                let words = lines.take_said(true);
                if !words.is_empty() {
                    messages.push(json!({ "role": "assistant", "content": text }));
                    messages.extend(words.into_iter().map(|w| json!({ "role": "user", "content": w })));
                    continue;
                }
                if !tools_json.as_array().is_none_or(Vec::is_empty) && stalled(&text) {
                    if traits.local || nudges < MOST_NUDGES {
                        nudges += 1;
                        live.notice(format!("It stopped in the middle of its task, so Catbot told it to go on ({nudges})."));
                        messages.push(json!({ "role": "assistant", "content": text }));
                        messages.push(json!({ "role": "user", "content": NUDGE }));
                        // It takes words again until it has really ended.
                        lines.said.lock().unwrap_or_else(|e| e.into_inner()).closed = false;
                        continue;
                    }
                    ended.error = Some("The AI stopped in the middle of its task several times. Press Continue to let it go on.".into());
                }
                return;
            }
            nudges = 0;
            let made: Vec<Value> = calls
                .iter()
                .map(|c| json!({ "id": c.id, "type": "function", "function": { "name": c.name, "arguments": c.arguments.to_string() } }))
                .collect();
            messages.push(json!({ "role": "assistant", "content": text, "tool_calls": made }));
            for call in &calls {
                let Some(output) = self.use_tool(&**provider, ctx, call, lines).await else {
                    ended.stopped = true;
                    return;
                };
                self.attach(output.assets, ended);
                messages.push(json!({ "role": "tool", "tool_call_id": call.id, "content": output.text, "ok": output.ok }));
            }
        }
    }

    /// Runs one tool call and shows it. None: the turn was stopped.
    async fn use_tool(&self, provider: &dyn ToolProviderPort, ctx: &ToolContext, call: &EngineToolCall, lines: &Lines) -> Option<ToolOutput> {
        lines.live.on_event(TurnEvent::ToolStarted {
            call_id: call.id.clone(),
            tool: call.name.clone(),
            summary: gist(&call.arguments),
            args: call.arguments.clone(),
        });
        let output = lines.or_stop(provider.call(ctx, &call.name, &call.arguments)).await?;
        lines.live.on_event(TurnEvent::ToolFinished {
            call_id: call.id.clone(),
            ok: output.ok,
            preview: output.text.chars().take(MOST_PREVIEW).collect(),
        });
        Some(output)
    }

    fn attach(&self, assets: Vec<Uuid>, ended: &mut Ended) {
        for id in assets {
            if let Some(file) = self.links.host.asset(id) {
                ended.attachments.push(ChatAttachment { asset_id: id, name: file.name, mime: file.mime, bytes: file.bytes });
            }
        }
    }

    /// The AI's own conversation, if it holds everything said here before this turn.
    fn session_for(&self, turn: &QueuedTurn, engine_id: &str, newest_before: Option<i64>) -> Option<EngineSession> {
        let (id, through) = self.hub.session(turn.thread_id, engine_id).ok().flatten()?;
        (newest_before.unwrap_or(0) <= through).then(|| EngineSession { engine_id: engine_id.into(), id })
    }

    /// Doubles each time, to a minute at most.
    fn wait_before(&self, attempt: u32) -> Duration {
        self.settings.first_wait.saturating_mul(1 << attempt.saturating_sub(1).min(5)).min(Duration::from_secs(60))
    }
}

/// Keeps the cut answer and asks for the rest of it.
fn carry_on(messages: &mut Vec<Value>, carried: &mut String, part: &str) {
    if !carried.is_empty() {
        messages.truncate(messages.len() - 2);
    }
    carried.push_str(part);
    messages.push(json!({ "role": "assistant", "content": carried }));
    messages.push(json!({ "role": "user", "content": CARRY_ON }));
}

/// What a call does, in a line: its command or its file where it has one.
fn gist(args: &Value) -> String {
    let what = ["command", "path", "text", "query", "url", "name", "title"].iter().find_map(|k| args[*k].as_str()).map(str::to_string);
    let line = what.unwrap_or_else(|| args.to_string()).split_whitespace().collect::<Vec<_>>().join(" ");
    match line.char_indices().nth(160) {
        Some((at, _)) => format!("{}…", &line[..at]),
        None => line,
    }
}

fn sentence(text: &str) -> String {
    let text = text.trim();
    if text.ends_with(['.', '!', '?']) { text.into() } else { format!("{text}.") }
}

fn refuses_pictures(said: &str) -> bool {
    let said = said.to_lowercase();
    ["image", "vision", "picture", "multimodal", "multi-modal"].iter().any(|w| said.contains(w))
}

/// A tool call that a small model wrote out as text.
fn written_tool_call(text: &str) -> Option<(String, Value)> {
    let (_, after) = text.split_once("<tool_call>")?;
    let (call, _) = after.split_once("</tool_call>")?;
    let call: Value = serde_json::from_str(call.trim()).ok()?;
    let name = call["tool"].as_str().or(call["name"].as_str())?.to_string();
    let args = [&call["args"], &call["arguments"]].into_iter().find(|a| a.is_object()).cloned();
    Some((name, args.unwrap_or_else(|| json!({}))))
}

/// Whether an answer with no tool calls stopped in the middle: nothing in it, or its last sentence
/// only says what it will do next ("Let me check the data.").
fn stalled(text: &str) -> bool {
    let text = text.trim();
    if text.is_empty() {
        return true;
    }
    if text.ends_with('?') {
        return false;
    }
    let body = text.trim_end_matches(['.', ':', '…', ' ', '\n']);
    let last = body.rsplit(['\n', '.', '!']).map(str::trim).find(|s| !s.is_empty()).unwrap_or(body);
    let last = last.trim_start_matches(['-', '*', '#', ' ']).to_lowercase();
    let last = ["now, ", "now ", "next, ", "next ", "first, ", "first ", "ok, ", "okay, ", "so "]
        .iter()
        .fold(last, |l, lead| l.strip_prefix(lead).map(str::to_string).unwrap_or(l));
    if ["let me know", "if you", "you can", "when you"].iter().any(|w| last.contains(w)) {
        return false;
    }
    ["let me ", "let's ", "i'll ", "i will ", "i'm going to ", "i am going to ", "going to "].iter().any(|w| last.starts_with(w))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stop_in_the_middle_is_told_from_an_answer() {
        for text in ["", "Let me check the file.", "Found it.\nNow I'll write the script:"] {
            assert!(stalled(text), "{text}");
        }
        for text in ["Done.", "Let me know if you want more.", "Shall I go on?", "The file has 3 lines."] {
            assert!(!stalled(text), "{text}");
        }
    }

    #[test]
    fn a_call_written_as_text_is_read() {
        let (name, args) = written_tool_call("Sure.<tool_call>{\"name\":\"read_file\",\"arguments\":{\"path\":\"a\"}}</tool_call>").unwrap();
        assert_eq!((name.as_str(), args["path"].as_str()), ("read_file", Some("a")));
        assert!(written_tool_call("<tool_call>nonsense</tool_call>").is_none());
    }
}
