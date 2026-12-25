//! Turns on a stand-in for the `claude` program (V1's own).
#![cfg(unix)]

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use engine_bridge::Helper;
use engine_claude::ClaudeDriver;
use engine_kit::Homes;
use engine_port::{EngineDriver, EngineFailure, EngineMessage, EngineOutcome, EngineSession, EngineTurn, FailureKind, ToolsDoor, TurnLinks};
use serde_json::{Value, json};
use tokio::sync::{Notify, watch};
use turn_port::{ApprovalAnswer, ApprovalAsk, ApprovalAskPort, TurnEvent, TurnObserver};
use uuid::Uuid;

/// Watches, and answers every question with `answer` once `go` lets it.
struct Person {
    seen: Mutex<Vec<TurnEvent>>,
    asked: Mutex<Vec<ApprovalAsk>>,
    answer: ApprovalAnswer,
    reached: Notify,
    go: Notify,
    waits: bool,
}
impl Person {
    fn new(answer: ApprovalAnswer) -> Arc<Self> {
        Arc::new(Self { seen: Mutex::default(), asked: Mutex::default(), answer, reached: Notify::new(), go: Notify::new(), waits: false })
    }
    fn waiting(answer: ApprovalAnswer) -> Arc<Self> {
        Arc::new(Self { waits: true, ..Arc::into_inner(Self::new(answer)).unwrap() })
    }
    fn text(&self) -> String {
        self.seen.lock().unwrap().iter().filter_map(|e| if let TurnEvent::Text { delta } = e { Some(delta.as_str()) } else { None }).collect()
    }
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
        if self.waits {
            self.go.notified().await;
        }
        self.answer.clone()
    }
}

struct Desk {
    dir: tempfile::TempDir,
    driver: ClaudeDriver,
}
impl Desk {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let program = dir.path().join("claude");
        let fake = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fake-claude.py");
        std::fs::write(&program, format!("#!/bin/sh\nFAKE_CLAUDE_LOG={}/log exec python3 {} \"$@\"\n", dir.path().display(), fake.display())).unwrap();
        std::fs::set_permissions(&program, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        let homes = Homes::at(dir.path().join("catbot"), dir.path());
        Self { driver: ClaudeDriver::new(vec![program], homes, Some(Helper::at(helper()))), dir }
    }
    fn turn(&self, text: &str) -> EngineTurn {
        let mut turn = EngineTurn::new(Uuid::new_v4(), "bot", self.dir.path());
        turn.messages = vec![EngineMessage::user(text)];
        turn
    }
    fn started_with(&self) -> Value {
        let log = std::fs::read_to_string(self.dir.path().join("log")).unwrap();
        serde_json::from_str(log.lines().last().unwrap()).unwrap()
    }
    async fn run(&self, turn: EngineTurn, person: &Arc<Person>) -> Result<EngineOutcome, EngineFailure> {
        let (_stop, cancel) = watch::channel(false);
        self.driver.run_turn(turn, TurnLinks::new(person.clone(), person.clone(), cancel)).await
    }
}

/// `examples/helper.rs`, which cargo builds with these tests.
fn helper() -> PathBuf {
    let me = std::env::current_exe().unwrap();
    me.parent().unwrap().parent().unwrap().join("examples/helper")
}

#[tokio::test]
async fn it_streams_and_goes_on_with_the_same_conversation() {
    let (desk, person) = (Desk::new(), Person::new(ApprovalAnswer::AllowOnce));
    let done = desk.run(desk.turn("hi"), &person).await.unwrap();
    assert_eq!((done.text.as_str(), person.text().as_str()), ("Hello, hi", "Hello, hi"));
    assert_eq!((done.context.used_tokens, done.context.limit_tokens), (Some(1212), Some(200_000)));
    let session = done.session.unwrap();

    let mut next = desk.turn("again");
    next.messages.insert(0, EngineMessage::user("hi"));
    next.session = Some(session.clone());
    let done = desk.run(next, &person).await.unwrap();
    assert_eq!(done.text, "Hello, again", "a resumed session isn't told the chat again");
    let args = desk.started_with()["args"].to_string();
    assert!(args.contains(&format!("\"--resume\",\"{}\"", session.id)), "{args}");
}

#[tokio::test]
async fn a_lost_conversation_starts_again_with_the_whole_chat() {
    let (desk, person) = (Desk::new(), Person::new(ApprovalAnswer::AllowOnce));
    let mut turn = desk.turn("and now?");
    turn.messages.insert(0, EngineMessage::user("My cat is Miso."));
    turn.session = Some(EngineSession { engine_id: "claude".into(), id: "gone-1".into() });
    let done = desk.run(turn, &person).await.unwrap();
    assert!(done.text.contains("Person: My cat is Miso.") && done.text.ends_with("and now?"), "{}", done.text);
}

#[tokio::test]
async fn a_step_waits_for_the_person_and_can_be_steered_meanwhile() {
    let (desk, person) = (Desk::new(), Person::waiting(ApprovalAnswer::AllowOnce));
    let (_stop, cancel) = watch::channel(false);
    let links = TurnLinks::new(person.clone(), person.clone(), cancel);
    let steering = links.steering.clone();
    let turn = desk.turn("approve");
    let running = tokio::spawn(async move { desk.driver.run_turn(turn, links).await });
    tokio::time::timeout(Duration::from_secs(30), person.reached.notified()).await.unwrap();
    assert!(steering.send("be quick").await);
    person.go.notify_one();
    let done = running.await.unwrap().unwrap();
    assert!(done.text.contains("Steered: be quick"), "{}", done.text);
    assert!(!steering.send("too late").await);
    let asked = person.asked.lock().unwrap();
    assert_eq!((asked[0].action_kind.as_str(), asked[0].detail.as_str(), asked[0].bot_id.as_str()), ("shell.run", "echo hi", "bot"));
    assert!(person.seen.lock().unwrap().iter().any(|e| matches!(e, TurnEvent::ToolFinished { ok: true, .. })));
}

#[tokio::test]
async fn a_no_reaches_the_bot_and_a_question_gets_its_answer() {
    let desk = Desk::new();
    let no = Person::new(ApprovalAnswer::Deny { reason: Some("Not today".into()) });
    desk.run(desk.turn("approve"), &no).await.unwrap();
    assert!(no.seen.lock().unwrap().iter().any(|e| matches!(e, TurnEvent::ToolFinished { ok: false, preview, .. } if preview.starts_with("Not today."))));
    let blue = Person::new(ApprovalAnswer::Choice { text: "Blue".into() });
    let done = desk.run(desk.turn("question"), &blue).await.unwrap();
    assert_eq!(done.text, r#"Answers: {"Which colour?": "Blue"}"#);
    assert_eq!(blue.asked.lock().unwrap()[0].choices, ["Red", "Blue"]);
}

#[tokio::test]
async fn catbots_tools_come_through_the_turns_door() {
    // A door that knows its key and has one tool.
    async fn door(headers: axum::http::HeaderMap, axum::Json(ask): axum::Json<Value>) -> axum::Json<Value> {
        assert_eq!(headers["authorization"], "Bearer turn-key");
        let result = match ask["method"].as_str().unwrap() {
            "tools/list" => json!({ "tools": [{ "name": "publish_page", "inputSchema": { "type": "object" } }] }),
            _ => json!({ "content": [{ "type": "text", "text": format!("published {}", ask["params"]["arguments"]["title"]) }] }),
        };
        axum::Json(json!({ "jsonrpc": "2.0", "id": ask["id"], "result": result }))
    }
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/mcp", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, axum::Router::new().route("/mcp", axum::routing::post(door))).await });
    let (desk, person) = (Desk::new(), Person::new(ApprovalAnswer::AllowOnce));
    let mut turn = desk.turn(r#"catbot-tool: publish_page {"title": "Beds"}"#);
    turn.tools_door = Some(ToolsDoor { url, key: "turn-key".into() });
    assert_eq!(desk.run(turn, &person).await.unwrap().text, "published \"Beds\"");
    assert!(!desk.started_with()["args"].to_string().contains("turn-key"), "the key is never on the command line");
}

#[tokio::test]
async fn failures_say_why_and_a_long_prompt_goes_in_a_file() {
    let (desk, person) = (Desk::new(), Person::new(ApprovalAnswer::AllowOnce));
    let limit = desk.run(desk.turn("limit"), &person).await.unwrap_err();
    assert!(limit.message.contains("usage limit reached|4102444800") && limit.session.is_some());
    assert_eq!(desk.run(desk.turn("crash"), &person).await.unwrap_err().message, "Error: something broke inside the CLI");
    assert_eq!(desk.run(desk.turn("fail quietly"), &person).await.unwrap_err().kind, FailureKind::Unavailable);
    assert_eq!(person.text(), "", "a failure isn't said in the bot's words");
    let mut turn = desk.turn("hi");
    turn.instructions = "Be kind. ".repeat(2000);
    desk.run(turn.clone(), &person).await.unwrap();
    assert_eq!(desk.started_with()["systemFile"], turn.instructions);
}

#[tokio::test]
async fn a_stop_ends_the_program_and_keeps_the_conversation() {
    let (desk, person) = (Desk::new(), Person::waiting(ApprovalAnswer::AllowOnce));
    let (stop, cancel) = watch::channel(false);
    let turn = desk.turn("approve");
    let links = TurnLinks::new(person.clone(), person.clone(), cancel);
    let running = tokio::spawn(async move { desk.driver.run_turn(turn, links).await });
    tokio::time::timeout(Duration::from_secs(30), person.reached.notified()).await.unwrap();
    stop.send(true).unwrap();
    let stopped = tokio::time::timeout(Duration::from_secs(5), running).await.unwrap().unwrap().unwrap_err();
    assert_eq!(stopped.kind, FailureKind::Cancelled);
    assert!(stopped.session.is_some());
}
