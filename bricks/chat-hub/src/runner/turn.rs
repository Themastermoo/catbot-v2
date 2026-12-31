//! One turn, from the message to the end of the answer.

use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use context_fit::{Fit, request_bytes, too_long};
use engine_port::{ApprovalMode, EngineFailure, EngineSession, EngineToolCall, EngineTurn, EngineUsage, FailureKind, Steering, TurnImage, TurnLinks};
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
/// How often a model may do exactly the same step in a row before it is slowed down.
const SAME_STEPS: u32 = 5;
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
    /// The AI's own conversation to go on with next time; `Err`: this AI has none now.
    pub kept: Option<Result<EngineSession, String>>,
}

/// What the AI is shown: the person's pictures, and the newest that tools made.
struct Pictures {
    own: Vec<TurnImage>,
    made: Vec<TurnImage>,
    /// It said that it reads only text.
    blind: bool,
}

impl Pictures {
    fn shown(&self) -> Vec<TurnImage> {
        if self.blind { Vec::new() } else { self.own.iter().chain(&self.made).cloned().collect() }
    }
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
        text.push_str("\n\nYour current instructions, persona, and folder/approval permissions are authoritative and supersede any earlier restrictions mentioned in prior messages of this chat.");
        text.push_str(&self.links.host.instructions(bot, ctx, traits.runs_tools_itself));
        text
    }

    /// Asks the AI, runs the tools it calls, and asks again, until it answers without any. The
    /// engine side tries failed requests again, carries cut answers on and goes to the fallbacks;
    /// none of that is done twice here.
    async fn converse(&self, bot: &BotProfile, turn: &QueuedTurn, ctx: &ToolContext, lines: &Lines, ended: &mut Ended) {
        let live = &lines.live;
        let mut engine_id = turn.engine_id.clone().unwrap_or_else(|| bot.engine_id.clone());
        let mut model = self.model_for(bot, &engine_id, turn.model.as_deref());
        let mut effort = bot.effort.clone();
        let mut traits = self.links.engine.traits(&engine_id);
        let mut past = match history::read(&self.hub, &*self.links.host, turn) {
            Ok(past) => past,
            Err(e) => {
                ended.error = Some(e.to_string());
                return;
            }
        };
        let system = json!({ "role": "system", "content": self.system_prompt(bot, ctx, &traits) });
        let mut messages = vec![system.clone()];
        messages.append(&mut past.messages);
        let mut session = self.session_for(turn, &engine_id, past.newest_before);
        let door = self.links.host.open_door(ctx);
        let folders = self.links.host.folders(bot, ctx);
        let window = |traits: &EngineTraits| self.window_for(bot, traits);
        let mut room = Room { fit: Fit::new(u64::from(window(&traits).unwrap_or(CLOUD_WINDOW))), history_end: messages.len(), ids: past.ids };
        let mut pictures = Pictures { own: past.images, made: Vec::new(), blind: false };

        let (mut refits, mut rounds) = (0, 0);
        let mut call_ids = std::collections::HashSet::new();
        let (mut last_step, mut same) = (String::new(), 0u32);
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
                let asked = Asked { bot, engine_id: &engine_id, model: &model, small: true };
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
            live.paragraph();
            let text_at = live.text_len();
            let step = EngineTurn {
                thread_id: Some(turn.thread_id),
                model: model.clone(),
                effort: effort.clone(),
                mode: ApprovalMode::parse(&bot.approval_mode),
                instructions: messages[0]["content"].as_str().unwrap_or_default().to_string(),
                messages: history::to_engine(&messages[1..]),
                images: pictures.shown(),
                tools,
                tools_door: door.as_ref().map(|d| d.door()),
                folders: folders.clone(),
                session: session.clone(),
                max_context: window(&traits).filter(|_| traits.local),
                ..EngineTurn::new(turn.turn_id, &bot.bot_id, &ctx.workspace_dir)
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
                Err(failure) => {
                    // The conversation as far as it got, so that Continue goes on from there.
                    ended.kept = failure.session.clone().map(Ok);
                    if lines.stopped() {
                        ended.stopped = true;
                        return;
                    }
                    if failure.kind == FailureKind::TooLong && refits < 2 {
                        refits += 1;
                        if !traits.runs_tools_itself {
                            room.fit = match failure.holds_tokens.map(u64::from).or_else(|| too_long(&failure.message).flatten()) {
                                Some(holds) => Fit { window: holds.min(room.fit.window), per_token: room.fit.per_token },
                                // It didn't say how much it holds: the guess of bytes per token was too high.
                                None => Fit { window: room.fit.window * 3 / 4, per_token: (room.fit.per_token * 0.75).max(2.0) },
                            };
                            continue;
                        }
                        if let Some(Ok(words)) = lines.or_stop(self.compact_now(bot, turn.thread_id, Some(turn.turn_id))).await {
                            live.notice(format!("This chat got too long for the AI. {words}"));
                            if let Ok(mut past) = history::read(&self.hub, &*self.links.host, turn) {
                                messages = vec![system.clone()];
                                messages.append(&mut past.messages);
                                session = self.session_for(turn, &engine_id, past.newest_before);
                                continue;
                            }
                        }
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
            let mut outcome = answer.outcome;
            if answer.engine_id != engine_id && !answer.engine_id.is_empty() {
                // A fallback took over; it keeps the rest of the turn.
                engine_id = answer.engine_id;
                model = outcome.model.clone();
                effort = None;
                traits = self.links.engine.traits(&engine_id);
                session = None;
                room.fit.window = u64::from(window(&traits).unwrap_or(CLOUD_WINDOW));
            }
            if live.text_len() == text_at && !outcome.text.is_empty() {
                live.on_event(TurnEvent::Text { delta: outcome.text.clone() });
            }
            pictures.blind |= outcome.pictures_left_out;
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
            // It says itself that it isn't done: Continue is offered.
            let unfinished = matches!(outcome.stop_reason.as_deref(), Some("length" | "stalled" | "max_tokens" | "max_turns"));
            if traits.runs_tools_itself {
                session = outcome.session.take();
                ended.kept = Some(session.clone().ok_or_else(|| engine_id.clone()));
                if let Some(door) = &door {
                    self.attach(door.take_assets(), ended);
                }
                // Words said before the program could take them.
                let words = lines.take_said(true);
                if words.is_empty() {
                    ended.stopped = unfinished;
                    return;
                }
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
            if calls.is_empty() {
                let words = lines.take_said(true);
                if words.is_empty() {
                    ended.stopped = unfinished;
                    return;
                }
                messages.push(json!({ "role": "assistant", "content": outcome.text }));
                messages.extend(words.into_iter().map(|w| json!({ "role": "user", "content": w })));
                continue;
            }
            // A model that does the same thing over and over is slowed down, not stopped: it may be
            // waiting for something to finish.
            let this_step: String = calls.iter().map(|c| format!("{} {}\n", c.name, c.arguments)).collect();
            same = if this_step == last_step { same + 1 } else { 0 };
            last_step = this_step;
            if same >= SAME_STEPS {
                let wait = self.wait_before(same - SAME_STEPS + 1);
                live.notice(format!("It does the same step again and again, so Catbot waits {} seconds before this one.", wait.as_secs().max(1)));
                if lines.or_stop(tokio::time::sleep(wait)).await.is_none() {
                    continue;
                }
            }
            let made: Vec<Value> = calls
                .iter()
                .map(|c| json!({ "id": c.id, "type": "function", "function": { "name": c.name, "arguments": c.arguments.to_string() } }))
                .collect();
            messages.push(json!({ "role": "assistant", "content": outcome.text, "tool_calls": made }));
            let mut drawn = Vec::new();
            for call in &calls {
                let Some(output) = self.use_tool(&**provider, ctx, call, lines).await else {
                    ended.stopped = true;
                    return;
                };
                drawn.extend(output.assets.iter().filter_map(|id| history::picture(&*self.links.host, *id)));
                self.attach(output.assets, ended);
                messages.push(json!({ "role": "tool", "tool_call_id": call.id, "content": output.text, "ok": output.ok }));
            }
            // APIs take pictures only from the person's side, so they come in a message of their own.
            if !drawn.is_empty() && !pictures.blind {
                let names: Vec<&str> = drawn.iter().map(|p| p.name.as_str()).collect();
                messages.push(json!({ "role": "user", "content": format!("[Pictures from the tools above: {}. Only the newest are shown to you.]", names.join(", ")) }));
                pictures.made = drawn;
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

/// A tool call that a small model wrote out as text.
fn written_tool_call(text: &str) -> Option<(String, Value)> {
    let (_, after) = text.split_once("<tool_call>")?;
    let (call, _) = after.split_once("</tool_call>")?;
    let call: Value = serde_json::from_str(call.trim()).ok()?;
    let name = call["tool"].as_str().or(call["name"].as_str())?.to_string();
    let args = [&call["args"], &call["arguments"]].into_iter().find(|a| a.is_object()).cloned();
    Some((name, args.unwrap_or_else(|| json!({}))))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_call_written_as_text_is_read() {
        let (name, args) = written_tool_call("Sure.<tool_call>{\"name\":\"read_file\",\"arguments\":{\"path\":\"a\"}}</tool_call>").unwrap();
        assert_eq!((name.as_str(), args["path"].as_str()), ("read_file", Some("a")));
        assert!(written_tool_call("<tool_call>nonsense</tool_call>").is_none());
    }
}
