//! Turns on a stand-in agent (V1's own).
#![cfg(unix)]

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use engine_acp::{AcpDriver, Agent, ask_models, forget_lists, known_levels, known_models, profile, sign_in};
use engine_kit::Homes;
use engine_port::{ApprovalMode, EngineDriver, EngineFailure, EngineMessage, EngineOutcome, EngineSession, EngineTurn, FailureKind, ToolsDoor, TurnLinks};
use serde_json::{Value, json};
use tokio::sync::watch;
use turn_port::{ApprovalAnswer, ApprovalAsk, ApprovalAskPort, TurnEvent, TurnObserver};
use uuid::Uuid;

struct Person(bool, Mutex<Vec<ApprovalAsk>>, Mutex<Vec<TurnEvent>>);
impl Person {
    fn new(yes: bool) -> Arc<Self> {
        Arc::new(Self(yes, Mutex::default(), Mutex::default()))
    }
    fn heard(&self, words: &str) -> bool {
        self.2.lock().unwrap().iter().any(|e| format!("{e:?}").contains(words))
    }
}
impl TurnObserver for Person {
    fn on_event(&self, event: TurnEvent) {
        self.2.lock().unwrap().push(event);
    }
}
#[async_trait]
impl ApprovalAskPort for Person {
    async fn ask(&self, ask: ApprovalAsk) -> ApprovalAnswer {
        self.1.lock().unwrap().push(ask);
        if self.0 { ApprovalAnswer::AllowOnce } else { ApprovalAnswer::Deny { reason: None } }
    }
}

struct Desk(tempfile::TempDir, Agent);
fn desk(id: &str, env: &str) -> Desk {
    let dir = tempfile::tempdir().unwrap();
    let program = dir.path().join("agent");
    let fake = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fake-acp.py");
    let at = dir.path().display();
    std::fs::write(&program, format!("#!/bin/sh\ncd . && {} FAKE_ACP_LOG={at}/log exec python3 {} \"$@\"\n", env.replace("DIR", &at.to_string()), fake.display())).unwrap();
    std::fs::set_permissions(&program, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    std::fs::create_dir_all(dir.path().join("work")).unwrap();
    let homes = Homes::at(dir.path().join("catbot"), dir.path());
    let agent = Agent { profile: profile(id).unwrap(), name: "The Agent".into(), program, homes, sign_in: "agent login".into() };
    Desk(dir, agent)
}
impl Desk {
    fn turn(&self, text: &str) -> EngineTurn {
        let mut turn = EngineTurn::new(Uuid::new_v4(), "bot", self.0.path().join("work"));
        turn.instructions = "Be kind.".into();
        turn.messages = vec![EngineMessage::user(text)];
        turn
    }
    async fn run(&self, turn: EngineTurn, person: &Arc<Person>) -> Result<EngineOutcome, EngineFailure> {
        let (_stop, cancel) = watch::channel(false);
        AcpDriver::new(self.1.clone(), None).run_turn(turn, TurnLinks::new(person.clone(), person.clone(), cancel)).await
    }
    fn log(&self) -> Vec<Value> {
        std::fs::read_to_string(self.0.path().join("log")).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect()
    }
}

#[tokio::test]
async fn a_loaded_sessions_replay_is_not_the_reply() {
    let (desk, person) = (desk("opencode", ""), Person::new(true));
    let mut turn = desk.turn("hello");
    (turn.model, turn.effort) = ("fake-flash".into(), Some("high".into()));
    turn.tools_door = Some(ToolsDoor { url: "http://127.0.0.1:9/mcp".into(), key: "k".into() });
    let done = desk.run(turn, &person).await.unwrap();
    assert_eq!(done.text, "Echo: hello (new)");
    assert!(done.usage.estimated && person.heard("goes on without them"), "no helper, and it doesn't speak HTTP");
    let log = desk.log();
    assert_eq!((log[1]["value"].as_str(), log[2]["value"].as_str()), (Some("fake-flash"), Some("high")), "its model, then its level: {log:?}");
    assert_eq!(known_models(&desk.1.homes, "opencode").unwrap().options.len(), 2);
    assert_eq!(known_levels(&desk.1.homes, "opencode").unwrap().options[2].1, "Deep");

    let again = Person::new(true);
    let mut next = desk.turn("look");
    next.session = done.session;
    assert_eq!(desk.run(next, &again).await.unwrap().text, "Looking.\n\nFound it.");
    assert!(!again.heard("Echo: hello") && !again.heard("old-1"));
    let mut lost = desk.turn("hi");
    lost.session = Some(EngineSession { engine_id: "opencode".into(), id: "other".into() });
    assert_eq!(desk.run(lost, &again).await.unwrap().text, "Echo: hi (new)");
}

#[tokio::test]
async fn edits_ask_once_and_stay_in_the_bots_folders() {
    let desk = desk("opencode", "");
    let notes = desk.0.path().join("work/notes.md");
    let no = Person::new(false);
    assert_eq!(desk.run(desk.turn("edit"), &no).await.unwrap().text, "Not allowed.");
    assert!(!notes.exists() && no.1.lock().unwrap()[0].action_kind == "fs.write");
    let yes = Person::new(true);
    assert_eq!(desk.run(desk.turn("edit"), &yes).await.unwrap().text, "Edited.");
    assert_eq!((std::fs::read_to_string(&notes).unwrap().as_str(), yes.1.lock().unwrap().len()), ("hello from the agent", 1));

    // A file that is a link out of the folder: even full access doesn't follow it.
    std::fs::remove_file(&notes).unwrap();
    let outside = desk.0.path().join("outside.md");
    std::os::unix::fs::symlink(&outside, &notes).unwrap();
    let mut free = desk.turn("edit");
    free.mode = ApprovalMode::BypassPermissions;
    assert_eq!(desk.run(free.clone(), &yes).await.unwrap().text, "Couldn't write.");
    assert!(!outside.exists());
    // A read-only folder holds at full access too.
    std::fs::remove_file(&notes).unwrap();
    free.folders.read_only = vec![desk.0.path().join("work")];
    assert_eq!(desk.run(free, &yes).await.unwrap().text, "Not allowed.");
}

#[tokio::test]
async fn antigravity_runs_on_its_own_profile_and_catbot_never_answers_for_the_person() {
    let (desk, person) = (desk("antigravity", "FAKE_ACP_GOOGLE=1"), Person::new(true));
    let done = desk.run(desk.turn("choose"), &person).await.unwrap();
    assert_eq!(done.text, "Which colour?\n- Red\n- Blue");
    let log = desk.log();
    assert_eq!(log.last().unwrap()["chose"], json!({ "outcome": "cancelled" }));
    assert!(person.1.lock().unwrap().is_empty());
    let own = desk.0.path().join("catbot/agents/antigravity/profile");
    assert_eq!(log[0]["args"], json!(["acp", "--gemini-dir", own, "--app-data-dir", "antigravity-acp", "--process-per-session"]));
    assert_eq!((log[0]["env"]["GEMINI_HOME"].as_str(), log[0]["env"]["AGY_CLI_FORCE_FILE_TOKEN_STORAGE"].as_str(), log[0]["env"]["AGY_CLI_DISABLE_AUTO_UPDATE"].as_str()), (own.to_str(), Some("1"), Some("true")));
}

#[tokio::test]
async fn it_lists_its_models_without_a_chat() {
    let desk = desk("antigravity", "FAKE_ACP_MODELS=DIR/models");
    std::fs::write(desk.0.path().join("models"), "gemini-4-neon gemini-4-hydrogen").unwrap();
    let ids: Vec<String> = ask_models(&desk.1).await.unwrap().options.into_iter().map(|(id, _)| id).collect();
    assert_eq!(ids, ["gemini-4-neon", "gemini-4-hydrogen"]);
    assert!(known_models(&desk.1.homes, "antigravity").is_some());
    forget_lists(&desk.1.homes, "antigravity");
    assert!(known_models(&desk.1.homes, "antigravity").is_none());
}

#[tokio::test]
async fn grok_takes_words_into_a_running_turn() {
    let (desk, person) = (desk("grok-cli", ""), Person::new(true));
    std::fs::create_dir_all(desk.1.homes.grok()).unwrap();
    std::fs::write(desk.1.homes.grok().join("auth.json"), "{}").unwrap();
    let (_stop, cancel) = watch::channel(false);
    let links = TurnLinks::new(person.clone(), person.clone(), cancel);
    let steering = links.steering.clone();
    let (driver, turn) = (AcpDriver::new(desk.1.clone(), None), desk.turn("slow"));
    let running = tokio::spawn(async move { driver.run_turn(turn, links).await });
    tokio::time::timeout(Duration::from_secs(20), async { while !person.heard("working.") { tokio::time::sleep(Duration::from_millis(20)).await } }).await.unwrap();
    assert!(steering.send("faster").await);
    assert_eq!(running.await.unwrap().unwrap().text, "working. done; steered: faster");
}

#[tokio::test]
async fn muse_signs_in_with_a_code_and_failures_say_why() {
    let desk = desk("muse-code", "FAKE_ACP_META=1 FAKE_ACP_APPROVE=DIR/approve");
    let person = Person::new(true);
    let out = desk.run(desk.turn("hi"), &person).await.unwrap_err();
    assert!(out.kind == FailureKind::NotSignedIn && out.message.contains("agent login"), "{out}");
    let (tx, rx) = tokio::sync::oneshot::channel();
    let (page, _task) = sign_in(&desk.1, |done| { let _ = tx.send(done); }).await.unwrap();
    let page = page.unwrap();
    assert_eq!((page.url.as_str(), page.code.as_deref()), ("https://auth.meta.com/oauth/device/?code=WVCW-VRLT", Some("WVCW-VRLT")));
    std::fs::write(desk.0.path().join("approve"), "").unwrap();
    assert_eq!(tokio::time::timeout(Duration::from_secs(20), rx).await.unwrap().unwrap(), Ok(()));
    assert!(desk.run(desk.turn("quota"), &person).await.unwrap_err().message.contains("RESOURCE_EXHAUSTED"));
}
