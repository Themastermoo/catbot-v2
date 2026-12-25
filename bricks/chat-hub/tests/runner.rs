//! Turns with a stand-in AI, stand-in tools and a stand-in person.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use chat_hub::links::{AssetFile, ChatEngine, ChatHost, EngineAnswer, EngineTraits, OpenDoor};
use chat_hub::{BotProfile, ChatMessage, FallbackEntry, NewTurn, RunnerLinks, RunnerSettings, SqliteChatHub, TurnRunner, TurnRunnerHandle};
use engine_port::{EngineFailure, EngineMessage, EngineOutcome, EngineSession, EngineToolCall, EngineTurn, EngineUsage, FailureKind, Folders, TurnLinks};
use serde_json::{Value, json};
use sql_ledger::SqlLedger;
use tokio::sync::Semaphore;
use turn_port::{ApprovalAnswer, ApprovalAsk, ApprovalAskPort, NoObserver, ToolContext, ToolDef, ToolOutput, ToolProviderPort, TurnError, TurnEvent, TurnOrigin, TurnRequest, TurnRunnerPort};
use uuid::Uuid;

/// What the stand-in AI does with one request.
enum Does {
    Say(&'static str),
    Call(&'static str, Value),
    /// Says this, and that it isn't done.
    Unfinished(&'static str),
    Fail(FailureKind, &'static str),
    /// Says this, then fails, with a conversation that can go on.
    Break(&'static str),
    /// Says this, then waits until it is let go or stopped.
    Hold(&'static str),
}

#[derive(Default)]
struct Ai {
    plan: Mutex<VecDeque<Does>>,
    asked: Mutex<Vec<(String, EngineTurn, usize)>>,
    go: Option<Semaphore>,
    /// It can't look at pictures.
    blind: std::sync::atomic::AtomicBool,
}

impl Ai {
    fn plan(&self, does: impl IntoIterator<Item = Does>) {
        self.plan.lock().unwrap().extend(does);
    }
    fn asked(&self) -> Vec<EngineTurn> {
        self.asked.lock().unwrap().iter().map(|(_, t, _)| t.clone()).collect()
    }
}

#[async_trait]
impl ChatEngine for Ai {
    /// "local" runs here; "program" is an account program; the rest are chat APIs.
    fn traits(&self, engine_id: &str) -> EngineTraits {
        EngineTraits {
            name: engine_id.into(),
            local: engine_id == "local",
            runs_tools_itself: engine_id == "program",
            answers_bare: engine_id != "program",
            compacts_itself: false,
            window: None,
            small_model: None,
        }
    }
    async fn run(&self, engine_id: &str, turn: EngineTurn, fallbacks: &[FallbackEntry], links: TurnLinks) -> Result<EngineAnswer, EngineFailure> {
        self.asked.lock().unwrap().push((engine_id.into(), turn.clone(), fallbacks.len()));
        let does = self.plan.lock().unwrap().pop_front().unwrap_or(Does::Say("ok"));
        let say = |text: &str| links.observer.on_event(TurnEvent::Text { delta: text.into() });
        let blind = !turn.images.is_empty() && self.blind.load(std::sync::atomic::Ordering::SeqCst);
        let mut outcome = EngineOutcome { pictures_left_out: blind, model: "m".into(), usage: EngineUsage { prompt_tokens: 10, completion_tokens: 2, ..Default::default() }, ..Default::default() };
        match does {
            Does::Say(text) => outcome.text = text.into(),
            Does::Call(name, arguments) => outcome.tool_calls = vec![EngineToolCall { id: format!("c{}", self.asked.lock().unwrap().len()), name: name.into(), arguments }],
            Does::Unfinished(text) => {
                outcome.text = text.into();
                outcome.stop_reason = Some("stalled".into());
            }
            Does::Fail(kind, why) => return Err(EngineFailure::new(kind, why)),
            Does::Break(text) => {
                say(text);
                let session = EngineSession { engine_id: engine_id.into(), id: "half".into() };
                return Err(EngineFailure::new(FailureKind::Broken, "the stream broke").with_session(Some(session)));
            }
            Does::Hold(text) => {
                say(text);
                let mut cancel = links.cancel.clone();
                tokio::select! {
                    pass = self.go.as_ref().unwrap().acquire() => pass.unwrap().forget(),
                    _ = cancel.wait_for(|s| *s) => return Err(EngineFailure::cancelled()),
                }
                outcome.text = text.into();
                return Ok(EngineAnswer { engine_id: engine_id.into(), engine_name: engine_id.into(), outcome });
            }
        }
        say(&outcome.text);
        if engine_id == "program" {
            outcome.session = Some(EngineSession { engine_id: engine_id.into(), id: "s1".into() });
        }
        Ok(EngineAnswer { engine_id: engine_id.into(), engine_name: engine_id.into(), outcome })
    }
}

/// `write` writes a file in the bot's folder after a yes; `big` answers a lot.
struct Tools(Arc<Person>, Arc<Mutex<Option<Uuid>>>);
#[async_trait]
impl ToolProviderPort for Tools {
    fn provider_id(&self) -> &str {
        "tools"
    }
    async fn tools(&self, _: &ToolContext) -> Vec<ToolDef> {
        ["write", "big", "look"].map(|n| ToolDef { name: n.into(), description: n.into(), parameters: json!({}) }).into()
    }
    async fn call(&self, ctx: &ToolContext, tool: &str, args: &Value) -> ToolOutput {
        if tool == "look" {
            return ToolOutput { ok: true, text: "The screen.".into(), assets: self.1.lock().unwrap().iter().copied().collect() };
        }
        if tool == "big" {
            return ToolOutput::ok("data ".repeat(3_000));
        }
        let ask = ApprovalAsk {
            ask_id: Uuid::new_v4(), turn_id: ctx.turn_id, thread_id: ctx.thread_id, bot_id: ctx.bot_id.clone(),
            action_kind: "fs.write".into(), summary: "Write".into(), detail: String::new(), choices: vec![],
        };
        if !self.0.ask(ask).await.allows() {
            return ToolOutput::failed("no");
        }
        std::fs::write(ctx.workspace_dir.join(args["path"].as_str().unwrap()), "bot\n").unwrap();
        ToolOutput::ok("written")
    }
}

/// Says yes once `yes` has a pass.
struct Person {
    yes: Semaphore,
    asked: Semaphore,
}
#[async_trait]
impl ApprovalAskPort for Person {
    async fn ask(&self, _: ApprovalAsk) -> ApprovalAnswer {
        self.asked.add_permits(1);
        self.yes.acquire().await.unwrap().forget();
        ApprovalAnswer::AllowOnce
    }
}

#[derive(Default)]
struct Host {
    events: Mutex<Vec<(String, Value)>>,
    files: Mutex<Vec<(Uuid, PathBuf, String)>>,
}
impl ChatHost for Host {
    fn publish(&self, topic: &str, payload: Value) {
        self.events.lock().unwrap().push((topic.into(), payload));
    }
    fn instructions(&self, _: &BotProfile, _: &ToolContext, _: bool) -> String {
        "\nMEMORY".into()
    }
    fn folders(&self, _: &BotProfile, ctx: &ToolContext) -> Folders {
        Folders { workspace: ctx.workspace_dir.clone(), ..Default::default() }
    }
    fn asset(&self, id: Uuid) -> Option<AssetFile> {
        let files = self.files.lock().unwrap();
        let (_, path, mime) = files.iter().find(|(i, ..)| *i == id)?;
        Some(AssetFile { name: path.file_name()?.to_string_lossy().into(), mime: mime.clone(), bytes: std::fs::metadata(path).ok()?.len(), path: path.clone() })
    }
    fn open_door(&self, _: &ToolContext) -> Option<Arc<dyn OpenDoor>> {
        None
    }
    fn command(&self, _: &str, text: &str) -> Option<String> {
        text.strip_prefix("/tidy ").map(|rest| format!("Use your skill tidy: {rest}"))
    }
    fn turn_ended(&self, _: Uuid) {}
}

struct World {
    tmp: tempfile::TempDir,
    ledger: Arc<Mutex<SqlLedger>>,
    hub: Arc<SqliteChatHub>,
    ai: Arc<Ai>,
    host: Arc<Host>,
    person: Arc<Person>,
    runner: Arc<TurnRunner>,
    /// What the tool `look` shows.
    screen: Arc<Mutex<Option<Uuid>>>,
}

impl World {
    fn new(engine: &str) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let ledger = Arc::new(Mutex::new(SqlLedger::open(&tmp.path().join("db.sqlite")).unwrap()));
        let world = Self::over(tmp, ledger);
        let mut bot = world.hub.get_bot("moxie").unwrap();
        bot.engine_id = engine.into();
        world.hub.upsert_bot(bot).unwrap();
        world
    }

    /// The same database after a restart.
    fn over(tmp: tempfile::TempDir, ledger: Arc<Mutex<SqlLedger>>) -> Self {
        let hub = Arc::new(SqliteChatHub::new(ledger.clone()).unwrap());
        let ai = Arc::new(Ai { go: Some(Semaphore::new(0)), ..Ai::default() });
        let host = Arc::new(Host::default());
        let person = Arc::new(Person { yes: Semaphore::new(0), asked: Semaphore::new(0) });
        let screen = Arc::new(Mutex::new(None));
        let tools = Arc::new(Tools(person.clone(), screen.clone()));
        let mut settings = RunnerSettings::new(tmp.path().join("home"));
        settings.first_wait = Duration::from_millis(5);
        settings.name_chats = false;
        let links = RunnerLinks { engine: ai.clone(), tools: tools.clone(), tools_on_demand: tools, asks: person.clone(), host: host.clone() };
        let runner = TurnRunner::new(hub.clone(), links, settings);
        Self { tmp, ledger, hub, ai, host, person, runner, screen }
    }

    fn chat(&self) -> Uuid {
        self.hub.create_thread("moxie", "Test".into()).unwrap().thread_id
    }

    fn send(&self, chat: Uuid, text: &str) -> chat_hub::Submitted {
        self.runner.submit(NewTurn { bot_id: "moxie".into(), thread_id: Some(chat), text: text.into(), ..Default::default() }).unwrap()
    }

    async fn until(&self, what: &str, done: impl Fn(&Self) -> bool) {
        for _ in 0..600 {
            if done(self) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("never: {what}; events: {:?}", self.host.events.lock().unwrap());
    }

    async fn quiet(&self, chat: Uuid) -> Vec<ChatMessage> {
        self.until("the chat is quiet", |w| !w.runner.busy(chat) && w.runner.turns().unwrap().iter().all(|t| t.thread_id != chat)).await;
        self.hub.list_messages(chat, 100).unwrap()
    }
}

fn words(messages: &[ChatMessage]) -> Vec<&str> {
    messages.iter().map(|m| m.content.as_str()).collect()
}

fn said_to(turn: &EngineTurn) -> Vec<String> {
    turn.messages
        .iter()
        .map(|m| match m {
            EngineMessage::User { text } => format!("user: {text}"),
            EngineMessage::Assistant { text, tool_calls } => format!("bot: {text}{}", tool_calls.iter().map(|c| format!("[{}]", c.name)).collect::<String>()),
            EngineMessage::ToolResult { ok, text, .. } => format!("tool {ok}: {}", text.chars().take(40).collect::<String>()),
        })
        .collect()
}

#[tokio::test]
async fn a_message_is_answered_in_the_background_and_a_page_can_catch_up() {
    let w = World::new("api");
    let chat = w.chat();
    w.ai.plan([Does::Hold("Beans"), Does::Say("Peas")]);
    let first = w.send(chat, "one");
    assert!(!first.queued);
    let second = w.send(chat, "two");
    assert!(second.queued);
    w.until("some words", |w| w.runner.turns().unwrap().first().is_some_and(|t| t.text == "Beans")).await;
    let turns = w.runner.turns().unwrap();
    assert_eq!(turns.iter().map(|t| t.state).collect::<Vec<_>>(), ["running", "queued"]);
    assert_eq!(turns[0].seq, 1);

    w.ai.go.as_ref().unwrap().add_permits(1);
    let messages = w.quiet(chat).await;
    assert_eq!(words(&messages), ["one", "Beans", "two", "Peas"]);
    assert_eq!(messages[1].turn_id, Some(first.turn_id));
    // The first turn did not hear the second message; the second heard both in order.
    let asked = w.ai.asked();
    assert_eq!(said_to(&asked[0]), ["user: one"]);
    assert_eq!(said_to(&asked[1]), ["user: one", "bot: Beans", "user: two"]);
    assert!(asked[0].instructions.contains("MEMORY"));

    let events = w.host.events.lock().unwrap().clone();
    let of = |topic: &str| events.iter().filter(|(t, _)| t == topic).map(|(_, p)| p.clone()).collect::<Vec<_>>();
    assert_eq!(of("turn.started").len(), 2);
    let done = &of("turn.finished")[0];
    assert_eq!((done["ok"].as_bool(), done["message"]["content"].as_str()), (Some(true), Some("Beans")));
    assert_eq!(of("turn.event")[0]["event"], json!({ "type": "text", "delta": "Beans" }));
}

#[tokio::test]
async fn two_chats_of_a_bot_run_at_once_and_stop_ends_only_one() {
    let w = World::new("api");
    let (a, b) = (w.chat(), w.chat());
    w.ai.plan([Does::Hold("Half of a"), Does::Hold("All of b")]);
    let first = w.send(a, "a");
    w.until("a runs", |w| w.ai.asked().len() == 1).await;
    w.send(b, "b");
    let waits = w.send(b, "taken back");
    w.until("both run", |w| w.ai.asked().len() == 2).await;
    assert!(w.runner.stop(waits.turn_id), "a waiting message is taken back");
    assert!(w.runner.stop(first.turn_id));
    let messages = w.quiet(a).await;
    assert_eq!(words(&messages), ["a", "Half of a"], "what it had said is kept");
    assert!(messages[1].stopped_early && w.runner.busy(b));
    w.ai.go.as_ref().unwrap().add_permits(1);
    assert_eq!(words(&w.quiet(b).await), ["b", "All of b"]);
    assert!(!w.runner.stop(first.turn_id));

    w.ai.plan([Does::Say("The rest")]);
    w.runner.continue_thread(a).unwrap();
    assert_eq!(w.quiet(a).await.last().unwrap().content, "The rest");
    assert!(w.runner.continue_thread(a).is_err(), "nothing is cut short now");
}

#[tokio::test]
async fn a_step_that_needs_a_yes_waits_and_then_the_turn_goes_on() {
    let w = World::new("api");
    let chat = w.chat();
    w.ai.plan([Does::Call("write", json!({ "path": "a.txt" })), Does::Say("Written.")]);
    w.send(chat, "write it");
    w.person.asked.acquire().await.unwrap().forget();
    let view = w.runner.turns().unwrap().remove(0);
    assert_eq!((view.tools[0].tool.as_str(), view.tools[0].state, view.tools[0].summary.as_str()), ("write", "running", "a.txt"));
    assert!(!w.tmp.path().join("home/bots/moxie/a.txt").exists());
    w.person.yes.add_permits(1);
    let messages = w.quiet(chat).await;
    assert_eq!(messages[1].content, "Written.");
    assert_eq!((messages[1].tool_trace[0].tool.as_str(), messages[1].tool_trace[0].ok), ("write", true));
    assert_eq!(said_to(&w.ai.asked()[1]), ["user: write it", "bot: [write]", "tool true: written"]);
    let changed = w.hub.list_checkpoints(chat).unwrap();
    assert_eq!(changed[0].files[0].path, "a.txt");

    // Stopped while it waits for the yes: the step does not run.
    w.ai.plan([Does::Call("write", json!({ "path": "b.txt" }))]);
    let turn = w.send(chat, "again");
    w.person.asked.acquire().await.unwrap().forget();
    w.runner.stop(turn.turn_id);
    let messages = w.quiet(chat).await;
    assert!(messages.last().unwrap().stopped_early && !w.tmp.path().join("home/bots/moxie/b.txt").exists());
}

#[tokio::test]
async fn words_put_into_a_running_turn_are_heard_in_it() {
    let w = World::new("api");
    let chat = w.chat();
    w.ai.plan([Does::Hold("Red."), Does::Say("Blue then.")]);
    let turn = w.send(chat, "a colour");
    w.until("it talks", |w| w.ai.asked().len() == 1).await;
    assert!(w.runner.steer(turn.turn_id, "not red").await.unwrap());
    w.ai.go.as_ref().unwrap().add_permits(1);
    let messages = w.quiet(chat).await;
    assert_eq!(said_to(&w.ai.asked()[1]), ["user: a colour", "bot: Red.", "user: not red"]);
    assert_eq!(words(&messages), ["a colour", "not red", "Red.\n\nBlue then."]);
    assert!(w.runner.steer(turn.turn_id, "late").await.is_err());

    // A program that takes no words: they wait as a new message.
    let mut bot = w.hub.get_bot("moxie").unwrap();
    bot.engine_id = "program".into();
    w.hub.upsert_bot(bot).unwrap();
    w.ai.plan([Does::Hold("Working")]);
    let turn = w.send(chat, "go");
    w.until("it works", |w| w.ai.asked().len() == 3).await;
    assert!(!w.runner.steer(turn.turn_id, "hurry").await.unwrap());
    w.ai.go.as_ref().unwrap().add_permits(1);
    assert!(words(&w.quiet(chat).await).ends_with(&["go", "Working", "hurry", "ok"]));
}

#[tokio::test]
async fn the_queue_survives_a_restart_and_what_ran_can_go_on() {
    let w = World::new("api");
    let chat = w.chat();
    w.ai.plan([Does::Call("big", json!({})), Does::Hold("Half")]);
    w.send(chat, "one");
    w.until("the second step", |w| w.ai.asked().len() == 2).await;
    w.send(chat, "two");
    // Catbot dies here: nothing is closed, only the database is left.
    let World { tmp, ledger, .. } = w;
    let w = World::over(tmp, ledger);
    w.ai.plan([Does::Say("Second answer")]);
    w.runner.resume().unwrap();
    let messages = w.quiet(chat).await;
    assert_eq!(messages.len(), 4);
    assert!(messages[1].stopped_early && messages[1].notices[0].contains("closed"));
    assert_eq!(words(&messages[2..]), ["two", "Second answer"]);

    // Closed properly, the words so far are kept.
    w.ai.plan([Does::Hold("Kept words")]);
    w.send(chat, "three");
    w.until("it talks", |w| w.ai.asked().len() == 2).await;
    w.runner.close(Duration::from_secs(5)).await;
    assert_eq!(w.hub.list_messages(chat, 1).unwrap()[0].content, "Kept words");
    assert!(w.runner.submit(NewTurn { bot_id: "moxie".into(), text: "x".into(), ..Default::default() }).is_err());
}

#[tokio::test]
async fn what_the_ai_did_not_finish_can_go_on_and_nothing_is_asked_twice() {
    let w = World::new("local");
    let chat = w.chat();
    // The engine side has tried again already, so a failure is the end of the turn.
    w.ai.plan([Does::Fail(FailureKind::Unavailable, "Ollama is not running")]);
    w.send(chat, "?");
    let answer = w.quiet(chat).await.remove(1);
    assert!(answer.stopped_early && answer.content == "Ollama is not running." && w.ai.asked().len() == 1);
    w.hub.add_message(chat, &chat_hub::NewMessage { role: "note".into(), content: "Scout asked Kiwi.".into(), ..Default::default() }).unwrap();
    w.ai.plan([Does::Unfinished("Let me check.")]);
    w.runner.continue_thread(chat).unwrap();
    let answer = w.quiet(chat).await.pop().unwrap();
    assert!(answer.stopped_early && answer.content == "Let me check.");
    assert!(said_to(&w.ai.asked()[1]).iter().all(|m| !m.contains("Scout asked")), "a note is nobody's words");
}

#[tokio::test]
async fn a_model_that_repeats_one_step_is_slowed_down_and_long_arguments_are_not_kept() {
    let w = World::new("local");
    let chat = w.chat();
    let step = || Does::Call("big", json!({ "text": "x".repeat(5_000) }));
    w.ai.plan((0..9).map(|_| step()).chain([Does::Say("Done.")]));
    w.send(chat, "go");
    let answer = w.quiet(chat).await.remove(1);
    assert_eq!(answer.notices.iter().filter(|n| n.contains("again and again")).count(), 4);
    assert!(answer.tool_trace[0].args["text"].as_str().unwrap().len() < 3_000);
}

#[tokio::test]
async fn a_long_chat_and_a_long_task_are_made_to_fit_a_short_memory() {
    let w = World::new("local");
    let mut bot = w.hub.get_bot("moxie").unwrap();
    bot.context_tokens = Some(8_192);
    w.hub.upsert_bot(bot).unwrap();
    let chat = w.chat();
    for n in 0..8 {
        w.ai.plan([Does::Say("Noted.")]);
        w.send(chat, &format!("fact {n}: {}", "bean ".repeat(400)));
        w.quiet(chat).await;
    }
    let before = w.ai.asked().len();
    // The next request is over: first comes the summary, asked bare, then the turn.
    w.ai.plan([Does::Say("SUMMARY of beans"), Does::Say("Here.")]);
    w.send(chat, &format!("so? {}", "pea ".repeat(1_500)));
    let messages = w.quiet(chat).await;
    let asked = w.ai.asked();
    let summary_ask = &asked[before];
    assert!(summary_ask.tools.is_empty() && summary_ask.tools_door.is_none(), "a one-off question has no tools");
    assert!(summary_ask.folders.workspace.ends_with("one-off"), "and no files in reach");
    let turn = asked.last().unwrap();
    assert!(said_to(turn)[0].contains("SUMMARY of beans"), "{:?}", said_to(turn)[0]);
    assert!(messages.last().unwrap().notices[0].contains("Summarised"));
    assert_eq!(turn.max_context, Some(8_192));
    assert!(w.hub.summary(chat).unwrap().unwrap().0.contains("SUMMARY"));
    assert_eq!(messages.len(), 18, "nothing is taken out of the chat itself");

    // A task with many big results folds its older steps and still ends.
    let chat = w.chat();
    w.ai.plan((0..8).map(|_| Does::Call("big", json!({}))).chain([Does::Say("Done.")]));
    w.send(chat, "dig");
    let answer = w.quiet(chat).await.remove(1);
    assert_eq!((answer.content.as_str(), answer.tool_trace.len()), ("Done.", 8));
    assert!(answer.notices.iter().any(|n| n.contains("Folded")), "{:?}", answer.notices);
}

#[tokio::test]
async fn compact_and_context_work_from_the_message_box_and_the_route() {
    let w = World::new("api");
    let chat = w.chat();
    for text in ["a", "b", "c", "d", "e"] {
        w.send(chat, text);
        w.quiet(chat).await;
    }
    w.ai.plan([Does::Say("In short: a to c")]);
    w.runner.compact(chat).unwrap();
    assert!(w.runner.compact(chat).is_err(), "one at a time");
    w.quiet(chat).await;
    assert!(w.hub.summary(chat).unwrap().unwrap().0.contains("In short"));
    w.send(chat, "f");
    w.quiet(chat).await;
    let turn = w.ai.asked().pop().unwrap();
    let heard = said_to(&turn);
    assert!(heard[0].contains("In short") && heard[1..] == ["user: d", "bot: ok", "user: e", "bot: ok", "user: f"], "{heard:?}");
    let asked = w.ai.asked().len();
    w.send(chat, "/context");
    let said = w.quiet(chat).await.pop().unwrap().content;
    assert!(said.starts_with("This chat uses ") && w.ai.asked().len() == asked, "{said}");
    let view = w.runner.context(chat).unwrap();
    assert_eq!((view.used_tokens, view.summarised, view.estimated), (10, true, false));

    let w = World::new("program");
    let chat = w.chat();
    w.send(chat, "a");
    w.quiet(chat).await;
    w.send(chat, "/compact");
    assert!(w.quiet(chat).await.pop().unwrap().content.contains("could not be compacted"));
    assert_eq!(w.ai.asked().len(), 1, "a program that can't be asked without tools is not asked");
}

#[tokio::test]
async fn an_account_program_keeps_its_conversation_until_another_ai_has_answered() {
    let w = World::new("program");
    let chat = w.chat();
    w.send(chat, "a");
    w.quiet(chat).await;
    w.send(chat, "b");
    w.quiet(chat).await;
    let other = NewTurn { bot_id: "moxie".into(), thread_id: Some(chat), text: "c".into(), engine_id: Some("api".into()), ..Default::default() };
    w.runner.submit(other).unwrap();
    w.quiet(chat).await;
    w.send(chat, "d");
    w.quiet(chat).await;
    let sessions: Vec<bool> = w.ai.asked().iter().map(|t| t.session.is_some()).collect();
    assert_eq!(sessions, [false, true, false, false]);
    assert_eq!(said_to(&w.ai.asked()[3]).len(), 7, "a fresh one is shown the whole chat");
    // A turn that broke off keeps the conversation as far as it got, for Continue.
    w.ai.plan([Does::Break("Half")]);
    w.send(chat, "e");
    w.quiet(chat).await;
    w.runner.continue_thread(chat).unwrap();
    w.quiet(chat).await;
    assert_eq!(w.ai.asked().pop().unwrap().session.unwrap().id, "half");
}

#[tokio::test]
async fn files_reactions_and_undone_changes_reach_the_bot() {
    let w = World::new("api");
    let chat = w.chat();
    let (note, picture) = (w.tmp.path().join("note.txt"), w.tmp.path().join("cat.png"));
    std::fs::write(&note, "hi").unwrap();
    std::fs::write(&picture, "png").unwrap();
    let ids = [Uuid::new_v4(), Uuid::new_v4()];
    w.host.files.lock().unwrap().extend([(ids[0], note.clone(), "text/plain".to_string()), (ids[1], picture, "image/png".to_string())]);
    // A tool's picture is shown too, until the AI says that it can't see.
    *w.screen.lock().unwrap() = Some(ids[1]);
    let look = || Does::Call("look", json!({}));
    w.ai.plan([look(), Does::Hold("A cat.")]);
    let sent = w.runner.submit(NewTurn { bot_id: "moxie".into(), thread_id: Some(chat), text: "look".into(), attachments: ids.into(), ..Default::default() }).unwrap();
    assert_eq!(sent.message.attachments[0].name, "note.txt");
    w.until("the first look", |w| w.ai.asked().len() == 2).await;
    w.ai.blind.store(true, std::sync::atomic::Ordering::SeqCst);
    w.ai.go.as_ref().unwrap().add_permits(1);
    let answer = w.quiet(chat).await.remove(1);
    let asked = w.ai.asked();
    assert_eq!((asked[0].images.len(), asked[1].images.len()), (1, 2));
    assert!(said_to(&asked[1]).last().unwrap().contains("Pictures from the tools above: cat.png"));
    assert_eq!(answer.attachments.len(), 1);
    assert!(said_to(&asked[0])[0].contains(&note.display().to_string()));
    assert_eq!(answer.content, "A cat.");
    let gone = NewTurn { bot_id: "moxie".into(), text: "x".into(), attachments: vec![Uuid::new_v4()], ..Default::default() };
    assert!(w.runner.submit(gone).is_err());

    w.hub.react(answer.id, "👍").unwrap();
    w.send(chat, "next");
    w.quiet(chat).await;
    assert!(said_to(&w.ai.asked()[2]).last().unwrap().contains("reacted: 👍 on your message \"A cat.\""));
    let turn = w.runner.submit(NewTurn { bot_id: "moxie".into(), thread_id: Some(chat), text: "/tidy the desk".into(), attachments: ids[1..].into(), ..Default::default() }).unwrap();
    assert_eq!(turn.message.content, "/tidy the desk");
    w.ai.plan([look(), look(), Does::Say("Tidy.")]);
    w.quiet(chat).await;
    let last = w.ai.asked().pop().unwrap();
    assert!(said_to(&w.ai.asked()[3]).last().unwrap().starts_with("user: Use your skill tidy: the desk"));
    assert!(last.images.is_empty(), "it said that it can't see");
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git")
        .args(["-c", "user.name=Person", "-c", "user.email=person@example.invalid"])
        .args(args)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(out.status.success());
    String::from_utf8_lossy(&out.stdout).into_owned()
}

#[tokio::test]
async fn a_whole_turn_and_its_undo_leave_the_persons_repository_alone() {
    let w = World::new("api");
    let project = w.tmp.path().join("project");
    std::fs::create_dir_all(&project).unwrap();
    git(&project, &["init", "-q"]);
    std::fs::write(project.join("mine.txt"), "mine\n").unwrap();
    git(&project, &["add", "."]);
    git(&project, &["commit", "-qm", "mine"]);
    std::fs::write(project.join("loose.txt"), "not added\n").unwrap();
    let state = || (git(&project, &["rev-parse", "HEAD"]), git(&project, &["log", "--all", "--oneline"]), git(&project, &["ls-files", "-s"]), std::fs::read(project.join(".git/index")).unwrap());
    let theirs = state();
    let mut bot = w.hub.get_bot("moxie").unwrap();
    bot.workspace_dir = Some(project.display().to_string());
    w.hub.upsert_bot(bot).unwrap();
    w.person.yes.add_permits(1);
    // The turn fails after it wrote: its changes can be undone all the same.
    w.ai.plan([Does::Call("write", json!({ "path": "mine.txt" })), Does::Fail(FailureKind::Limit, "out of usage")]);
    let chat = w.chat();
    w.send(chat, "write");
    let answer = w.quiet(chat).await.remove(1);
    assert!(answer.stopped_early);
    assert_eq!(std::fs::read_to_string(project.join("mine.txt")).unwrap(), "bot\n");
    assert_eq!(state(), theirs);
    w.hub.undo_last_checkpoint(chat, &w.tmp.path().join("home/checkpoints")).unwrap();
    assert_eq!(std::fs::read_to_string(project.join("mine.txt")).unwrap(), "mine\n");
    assert_eq!(std::fs::read_to_string(project.join("loose.txt")).unwrap(), "not added\n");
    assert_eq!(state(), theirs);
    w.send(chat, "and now?");
    w.quiet(chat).await;
    assert!(said_to(&w.ai.asked()[2]).last().unwrap().contains("undid your changes to mine.txt"));
}

#[tokio::test]
async fn other_bricks_run_turns_wait_for_them_and_stop_them() {
    let w = World::new("api");
    let port = TurnRunnerHandle(w.runner.clone());
    let job = Uuid::new_v4();
    let (stop, cancel) = tokio::sync::watch::channel(false);
    let request = |turn_id| TurnRequest {
        turn_id, bot_id: "moxie".into(), thread_id: None, text: "brief".into(), attachments: vec![],
        origin: TurnOrigin::Schedule { job_id: job }, engine_id: None, model: None, cancel: cancel.clone(),
    };
    w.ai.plan([Does::Say("Morning."), Does::Hold("Half")]);
    let done = port.run_turn(request(Uuid::new_v4()), Arc::new(NoObserver)).await.unwrap();
    assert_eq!((done.reply.as_str(), done.stopped_early), ("Morning.", false));
    let chat = w.hub.get_thread(done.thread_id).unwrap();
    assert!(chat.origin.unwrap().starts_with("schedule:"));

    let p = port.clone();
    let r = request(Uuid::new_v4());
    let running = tokio::spawn(async move { p.run_turn(r, Arc::new(NoObserver)).await });
    w.until("it runs", |w| w.ai.asked().len() == 2).await;
    stop.send(true).unwrap();
    let stopped = running.await.unwrap().unwrap();
    assert!(stopped.stopped_early && stopped.thread_id == done.thread_id, "the job's own chat again");

    // A caller that goes away takes its turn with it.
    w.ai.plan([Does::Hold("Alone")]);
    let (_keep, cancel) = tokio::sync::watch::channel(false);
    let (p, mut r) = (port.clone(), request(Uuid::new_v4()));
    r.cancel = cancel;
    let left = tokio::spawn(async move { p.run_turn(r, Arc::new(NoObserver)).await });
    w.until("it runs", |w| w.ai.asked().len() == 3).await;
    left.abort();
    assert!(w.quiet(done.thread_id).await.last().unwrap().stopped_early);
    let mut nobody = request(Uuid::new_v4());
    nobody.bot_id = "nobody".into();
    assert_eq!(port.run_turn(nobody, Arc::new(NoObserver)).await, Err(TurnError::UnknownBot("nobody".into())));
}
