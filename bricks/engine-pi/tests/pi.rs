//! Turns on a stand-in for Pi (V1's own).
#![cfg(unix)]

use std::path::Path;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use engine_bridge::Helper;
use engine_kit::Homes;
use engine_pi::{PiDriver, models};
use engine_port::{ApprovalMode, EngineDriver, EngineFailure, EngineMessage, EngineOutcome, EngineTurn, FailureKind, ToolsDoor, TurnLinks};
use serde_json::Value;
use tokio::sync::watch;
use turn_port::{ApprovalAnswer, ApprovalAsk, ApprovalAskPort, NoObserver};
use uuid::Uuid;

struct Person(bool, Mutex<Vec<ApprovalAsk>>);
#[async_trait]
impl ApprovalAskPort for Person {
    async fn ask(&self, ask: ApprovalAsk) -> ApprovalAnswer {
        self.1.lock().unwrap().push(ask);
        if self.0 { ApprovalAnswer::AllowTurn } else { ApprovalAnswer::Deny { reason: None } }
    }
}

struct Desk(tempfile::TempDir, PiDriver, Homes, std::path::PathBuf);
fn desk() -> Desk {
    let dir = tempfile::tempdir().unwrap();
    let program = dir.path().join("pi");
    let fake = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fake-pi.py");
    std::fs::write(&program, format!("#!/bin/sh\nFAKE_PI_LOG={}/log exec python3 {} \"$@\"\n", dir.path().display(), fake.display())).unwrap();
    std::fs::set_permissions(&program, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    std::fs::create_dir_all(dir.path().join("work")).unwrap();
    let homes = Homes::at(dir.path().join("catbot"), dir.path());
    Desk(dir, PiDriver::new(program.clone(), homes.clone(), Some(Helper::at("/opt/catbot"))), homes, program)
}
impl Desk {
    async fn run(&self, text: &str, yes: bool, change: impl FnOnce(&mut EngineTurn)) -> (Result<EngineOutcome, EngineFailure>, Vec<ApprovalAsk>) {
        let mut turn = EngineTurn::new(Uuid::new_v4(), "../bot", self.0.path().join("work"));
        turn.instructions = "Be kind.".into();
        turn.messages = vec![EngineMessage::user("My cat is Miso."), EngineMessage::user(text)];
        change(&mut turn);
        let person = Arc::new(Person(yes, Mutex::default()));
        let (_stop, cancel) = watch::channel(false);
        let done = self.1.run_turn(turn, TurnLinks::new(Arc::new(NoObserver), person.clone(), cancel)).await;
        (done, std::mem::take(&mut *person.1.lock().unwrap()))
    }
    fn log(&self) -> Vec<Value> {
        std::fs::read_to_string(self.0.path().join("log")).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect()
    }
}

#[tokio::test]
async fn it_answers_resumes_and_gets_catbots_extension() {
    let desk = desk();
    let door = ToolsDoor { url: "http://127.0.0.1:9/mcp".into(), key: "turn-key".into() };
    let done = desk.run("hello", true, |t| t.tools_door = Some(door)).await.0.unwrap();
    assert_eq!((done.text.as_str(), done.usage.prompt_tokens, done.usage.cached_prompt_tokens), ("Echo: hello (new)", 150, 30));
    let log = desk.log();
    assert!(log[0]["extension"].as_str().unwrap().contains("catbot-approval") && log[0]["instructions"] == "Be kind.");
    assert!(log[0]["mcp"].as_str().unwrap().contains("/opt/catbot") && !log[0]["args"].to_string().contains("turn-key"));
    assert!(log[0]["args"].to_string().contains("\"--no-approve\"") && !log[0]["args"].to_string().contains("/../bot"));
    assert!(log[1]["got"]["message"].as_str().unwrap().contains("Person: My cat is Miso."));

    let session = done.session.clone();
    assert_eq!(desk.run("more", true, |t| t.session = session).await.0.unwrap().text, "Echo: more (resumed)");
    assert_eq!(desk.log().last().unwrap()["got"]["message"], "more");
    // A session Pi no longer has: a new one, told the chat.
    std::fs::remove_dir_all(desk.2.agent("pi").join("bots")).unwrap();
    assert_eq!(desk.run("again", true, |t| t.session = done.session).await.0.unwrap().text, "Echo: again (new)");
}

#[tokio::test]
async fn steps_ask_with_all_they_would_do() {
    let desk = desk();
    let (done, asked) = desk.run("please edit", false, |_| {}).await;
    assert_eq!(done.unwrap().text, "Didn't edit it.");
    assert!(asked[0].action_kind == "fs.write" && asked[0].detail.contains("hello from pi"), "{}", asked[0].detail);
    assert!(!desk.0.path().join("work/notes.md").exists());
    let (done, asked) = desk.run("please run", true, |t| t.mode = ApprovalMode::AcceptEdits).await;
    assert_eq!((done.unwrap().text.as_str(), asked[0].action_kind.as_str(), asked[0].detail.as_str()), ("Ran it.", "shell.run", "ls"));
}

#[tokio::test]
async fn it_lists_models_and_says_how_to_set_it_up() {
    let desk = desk();
    let listed = models(&desk.3, &desk.2).await.unwrap();
    assert_eq!((listed[0].id.as_str(), listed[0].thinks), ("openai/gpt-5", true));
    let failed = desk.run("fail", true, |_| {}).await.0.unwrap_err();
    assert!(failed.kind == FailureKind::NotSignedIn && failed.message.contains("pi auth login"), "{failed}");
}
