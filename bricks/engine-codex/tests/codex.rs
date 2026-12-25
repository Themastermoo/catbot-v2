//! Turns on a stand-in for `codex app-server` (V1's own).
#![cfg(unix)]

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use engine_codex::{CodexDriver, account, compact, models, plan_windows, sign_in};
use engine_kit::Homes;
use engine_port::{ApprovalMode, EngineDriver, EngineFailure, EngineMessage, EngineOutcome, EngineSession, EngineTurn, FailureKind, ToolsDoor, TurnImage, TurnLinks};
use serde_json::Value;
use tokio::sync::{Notify, watch};
use turn_port::{ApprovalAnswer, ApprovalAsk, ApprovalAskPort, TurnEvent, TurnObserver};
use uuid::Uuid;

struct Person {
    seen: Mutex<Vec<TurnEvent>>,
    asked: Mutex<Vec<ApprovalAsk>>,
    yes: bool,
    reached: Notify,
    go: Option<Notify>,
}
fn person(yes: bool, waits: bool) -> Arc<Person> {
    Arc::new(Person { seen: Mutex::default(), asked: Mutex::default(), yes, reached: Notify::new(), go: waits.then(Notify::new) })
}
impl TurnObserver for Person {
    fn on_event(&self, event: TurnEvent) {
        self.seen.lock().unwrap().push(event);
    }
}
#[async_trait]
impl ApprovalAskPort for Person {
    async fn ask(&self, ask: ApprovalAsk) -> ApprovalAnswer {
        self.asked.lock().unwrap().push(ask);
        self.reached.notify_one();
        if let Some(go) = &self.go {
            go.notified().await;
        }
        if self.yes { ApprovalAnswer::AllowOnce } else { ApprovalAnswer::Deny { reason: None } }
    }
}

struct Desk {
    dir: tempfile::TempDir,
    homes: Homes,
    program: std::path::PathBuf,
}
impl Desk {
    fn new(signed_in: bool) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let program = dir.path().join("codex");
        let fake = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fake-codex.py");
        std::fs::write(&program, format!("#!/bin/sh\nFAKE_CODEX_LOG={}/log exec python3 {} \"$@\"\n", dir.path().display(), fake.display())).unwrap();
        std::fs::set_permissions(&program, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        let homes = Homes::at(dir.path().join("catbot"), dir.path());
        std::fs::create_dir_all(dir.path().join("work")).unwrap();
        std::fs::create_dir_all(homes.codex()).unwrap();
        if signed_in {
            std::fs::write(homes.codex().join("auth.json"), r#"{"auth_mode":"chatgpt"}"#).unwrap();
        }
        Self { dir, homes, program }
    }
    fn turn(&self, text: &str) -> EngineTurn {
        let mut turn = EngineTurn::new(Uuid::new_v4(), "bot", self.dir.path().join("work"));
        turn.messages = vec![EngineMessage::user(text)];
        turn
    }
    fn driver(&self) -> CodexDriver {
        CodexDriver::new(self.program.clone(), self.homes.clone(), None)
    }
    async fn run(&self, turn: EngineTurn, person: &Arc<Person>) -> Result<EngineOutcome, EngineFailure> {
        let (_stop, cancel) = watch::channel(false);
        self.driver().run_turn(turn, TurnLinks::new(person.clone(), person.clone(), cancel)).await
    }
    fn sent(&self, method: &str) -> Value {
        let log = std::fs::read_to_string(self.dir.path().join("log")).unwrap();
        log.lines().filter_map(|l| serde_json::from_str::<Value>(l).ok()).rfind(|m| m["method"] == method).unwrap()["params"].clone()
    }
}

#[tokio::test]
async fn it_streams_counts_and_resumes() {
    let (desk, person) = (Desk::new(true), person(true, false));
    let mut turn = desk.turn("hello");
    turn.tools_door = Some(ToolsDoor { url: "http://127.0.0.1:9/mcp".into(), key: "turn-key".into() });
    turn.images = vec![TurnImage { name: "../../x.png".into(), mime: "image/png".into(), bytes: Arc::from(&b"png"[..]) }];
    let done = desk.run(turn, &person).await.unwrap();
    assert_eq!(done.text, "Echo: hello (new)");
    assert_eq!((done.usage.prompt_tokens, done.usage.cached_prompt_tokens, done.context.limit_tokens), (120, 20, Some(272_000)));
    let started = desk.sent("thread/start");
    assert_eq!((started["sandbox"].as_str(), started["approvalPolicy"].as_str()), (Some("read-only"), Some("untrusted")), "ask runs it read-only");
    assert_eq!(started["config"]["mcp_servers"]["catbot"]["http_headers"]["Authorization"], "Bearer turn-key");
    let picture = desk.sent("turn/start")["input"][1]["path"].as_str().unwrap().to_string();
    assert!(picture.ends_with("/picture-1.png") && !Path::new(&picture).exists(), "it goes with the turn: {picture}");

    let mut next = desk.turn("more");
    next.messages.insert(0, EngineMessage::user("hello"));
    next.session = done.session;
    assert_eq!(desk.run(next.clone(), &person).await.unwrap().text, "Echo: more (resumed)");
    // A thread it no longer has: a new one, told the chat.
    next.session = Some(EngineSession { engine_id: "codex".into(), id: "th-gone".into() });
    assert_eq!(desk.run(next, &person).await.unwrap().text, "Echo: more (new)");
    assert!(desk.sent("turn/start")["input"][0]["text"].as_str().unwrap().contains("Person: hello"));
}

#[tokio::test]
async fn commands_and_changes_ask_and_a_no_holds() {
    let desk = Desk::new(true);
    let no = person(false, false);
    assert_eq!(desk.run(desk.turn("edit it"), &no).await.unwrap().text, "Not edited.");
    assert!(!desk.dir.path().join("work/notes.md").exists());
    assert_eq!(desk.run(desk.turn("run it"), &no).await.unwrap().text, "Didn't run it.");
    {
        let asked = no.asked.lock().unwrap();
        assert!(asked[0].action_kind == "fs.write" && asked[0].detail.contains("+hello"), "the change itself is shown: {}", asked[0].detail);
        assert_eq!((asked[1].action_kind.as_str(), asked[1].detail.as_str()), ("shell.run", "ls\n\nlist the folder"));
    }
    let mut plan = desk.turn("run it");
    plan.mode = ApprovalMode::Plan;
    let yes = person(true, false);
    assert_eq!(desk.run(plan, &yes).await.unwrap().text, "Didn't run it.");
    assert!(yes.asked.lock().unwrap().is_empty(), "plan mode refuses without asking");
}

#[tokio::test]
async fn words_reach_a_running_turn() {
    let (desk, person) = (Desk::new(true), person(true, true));
    let (_stop, cancel) = watch::channel(false);
    let links = TurnLinks::new(person.clone(), person.clone(), cancel);
    let steering = links.steering.clone();
    let (driver, turn) = (desk.driver(), desk.turn("run it"));
    let running = tokio::spawn(async move { driver.run_turn(turn, links).await });
    tokio::time::timeout(Duration::from_secs(30), person.reached.notified()).await.unwrap();
    assert!(steering.send("only the first").await);
    person.go.as_ref().unwrap().notify_one();
    assert_eq!(running.await.unwrap().unwrap().text, "Ran it. Steered: only the first");
}

#[tokio::test]
async fn failures_say_what_to_do() {
    let (desk, person) = (Desk::new(true), person(true, false));
    let out = desk.run(desk.turn("fail"), &person).await.unwrap_err();
    assert!(out.kind == FailureKind::NotSignedIn && out.message.contains("codex login"), "{out}");
    assert!(desk.run(desk.turn("quota"), &person).await.unwrap_err().message.contains("try again at 5:23 PM"));
    let signed_out = Desk::new(false);
    assert_eq!(signed_out.run(signed_out.turn("hi"), &person).await.unwrap_err().kind, FailureKind::NotSignedIn);
}

#[tokio::test]
async fn it_signs_in_lists_models_and_shortens_a_thread() {
    let desk = Desk::new(false);
    assert!(!account(&desk.program, &desk.homes).await.unwrap().signed_in);
    let (tx, rx) = tokio::sync::oneshot::channel();
    let (page, _task) = sign_in(&desk.program, &desk.homes, |done| { let _ = tx.send(done); }).await.unwrap();
    assert_eq!((page.url.as_deref(), page.code.as_deref()), (Some("https://auth.openai.com/codex/device"), Some("ABCD-1234")));
    assert_eq!(tokio::time::timeout(Duration::from_secs(30), rx).await.unwrap().unwrap(), Ok(()));
    assert_eq!(account(&desk.program, &desk.homes).await.unwrap().email.as_deref(), Some("person@example.com"));
    let listed: Vec<String> = models(&desk.program, &desk.homes).await.unwrap().into_iter().map(|m| m.id).collect();
    assert_eq!(listed, ["gpt-5.5-codex"], "hidden ones stay out");
    let windows = plan_windows(&desk.program, &desk.homes).await.unwrap();
    assert_eq!((windows[0].label.as_str(), windows[0].used_percent, windows[1].label.as_str()), ("This session", 42.0, "This week"));
    compact(&desk.program, &desk.homes, desk.dir.path(), "th-1").await.unwrap();
    assert_eq!(desk.sent("thread/compact/start")["threadId"], "th-1");
}
