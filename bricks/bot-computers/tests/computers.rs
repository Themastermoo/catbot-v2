//! Against a stand-in for Podman. Nothing here runs a container.

use std::path::Path;
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use bot_computers::{Change, Computers, ComputerTools, SecretSource};
use serde_json::{Value, json};
use sql_ledger::SqlLedger;
use turn_port::{ApprovalAnswer, ApprovalAsk, ApprovalAskPort, ToolContext, ToolOutput, ToolProviderPort};
use uuid::Uuid;

struct Person(Mutex<ApprovalAnswer>);
#[async_trait]
impl ApprovalAskPort for Person {
    async fn ask(&self, _ask: ApprovalAsk) -> ApprovalAnswer {
        self.0.lock().unwrap().clone()
    }
}

struct OneSecret;
#[async_trait]
impl SecretSource for OneSecret {
    fn allowed(&self, bot_id: &str) -> bool {
        bot_id == "ada"
    }
    async fn read(&self, _: &str, wanted: &[(String, String)], _: &str) -> Result<Vec<(String, String)>, String> {
        Ok(wanted.iter().map(|(n, _)| (n.clone(), "hunter2-value".into())).collect())
    }
    fn scrub(&self, text: &str, secrets: &[(String, String)]) -> String {
        secrets.iter().fold(text.into(), |t: String, (n, v)| t.replace(v, &format!("[secret {n}]")))
    }
}

struct Set {
    computers: Arc<Computers>,
    tools: ComputerTools,
    person: Arc<Person>,
    words: Vec<String>,
    tmp: tempfile::TempDir,
}

impl Drop for Set {
    fn drop(&mut self) {
        // The stand-in screens end with the test, however it ends.
        for name in ["catbot2-computer-ada", "catbot2-computer-ada-gate"] {
            let _ = Command::new(&self.words[0]).args(&self.words[1..]).args(["rm", "-f", name]).status();
        }
    }
}

fn set(idle: Duration) -> Set {
    let tmp = tempfile::tempdir().unwrap();
    let at = |name: &str| tmp.path().join(name).display().to_string();
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fake-engine.py").display().to_string();
    let words = vec!["env".into(), format!("FAKE_ENGINE_STATE={}", at("state")), format!("FAKE_ENGINE_LOG={}", at("log")), "python3".into(), script];
    let ledger = Arc::new(Mutex::new(SqlLedger::open_in_memory().unwrap()));
    let computers = Arc::new(Computers::new(ledger, tmp.path().join("computer"), Some(words.clone()), idle, Arc::new(|| {})).unwrap());
    let person = Arc::new(Person(Mutex::new(ApprovalAnswer::Choice { text: "Done, carry on".into() })));
    let tools = ComputerTools::new(Arc::clone(&computers), Arc::new(OneSecret), person.clone(), Arc::new(|jpeg| if jpeg.starts_with(b"\xff\xd8") { Ok(Uuid::new_v4()) } else { Err("no picture".into()) }));
    Set { computers, tools, person, words, tmp }
}

impl Set {
    fn log(&self) -> String {
        std::fs::read_to_string(self.tmp.path().join("log")).unwrap_or_default()
    }
    async fn call(&self, bot: &str, tool: &str, args: Value) -> ToolOutput {
        let ctx = ToolContext { bot_id: bot.into(), thread_id: None, turn_id: Uuid::new_v4(), approval_mode: "default".into(), workspace_dir: self.tmp.path().into() };
        self.tools.call(&ctx, tool, &args).await
    }
    async fn give(&self) {
        self.computers.change("ada", Change { on: Some(true), ..Default::default() }).await.unwrap();
        self.computers.start("ada").await.unwrap();
    }
    async fn state(&self) -> String {
        self.computers.view().await["computers"][0]["state"].as_str().unwrap_or("none").into()
    }
}

const LONG: Duration = Duration::from_secs(3600);

#[tokio::test]
async fn a_bot_with_a_computer_runs_commands_and_uses_its_screen() {
    let s = set(LONG);
    assert!(!s.call("ada", "computer_run", json!({ "command": "echo hi" })).await.ok, "none until the person gives one");
    s.computers.change("ada", Change { on: Some(true), ..Default::default() }).await.unwrap();
    let first = s.call("ada", "computer_run", json!({ "command": "echo hi" })).await;
    assert!(!first.ok && first.text.contains("being set up"));
    s.computers.start("ada").await.unwrap();
    let ran = s.call("ada", "computer_run", json!({ "command": "echo hi; exit 3" })).await;
    assert!(!ran.ok && ran.text.contains("exit 3") && ran.text.contains("hi") && ran.text.starts_with("<untrusted_data"), "{}", ran.text);
    assert_eq!(s.call("ada", "computer_screen", json!({ "action": "screenshot" })).await.assets.len(), 1);
    assert!(s.call("ada", "computer_screen", json!({ "action": "type", "text": "--help; $(id)" })).await.ok);
    assert!(s.log().contains("\"--\", \"--help; $(id)\""), "typed words stay words");
    let made = s.log().lines().find(|l| l.contains("\"run\", \"-d\"")).unwrap().to_string();
    assert!(made.contains("127.0.0.1::6080") && !made.contains("\"-v\"") && !made.contains("--mount") && !made.contains("privileged"), "{made}");
    assert!(s.computers.view_file("vnc.html").is_some() && s.computers.view_file("../build/Dockerfile").is_none());
}

#[tokio::test]
async fn a_secret_reaches_the_command_and_not_the_answer_or_the_command_line() {
    let s = set(LONG);
    s.give().await;
    let ran = s.call("ada", "computer_run", json!({ "command": "echo got $GH", "secrets": { "GH": "op://Bots/GitHub/password" } })).await;
    assert!(ran.text.contains("got [secret GH]"), "{}", ran.text);
    assert!(s.call("ada", "secret_to_file", json!({ "reference": "op://Bots/GitHub/password", "path": "~/deep/token" })).await.ok);
    assert_eq!(std::fs::read_to_string(s.tmp.path().join("state.home/deep/token")).unwrap(), "hunter2-value");
    assert!(!s.log().contains("hunter2"));
}

#[tokio::test]
async fn listed_sites_go_through_a_gate_and_the_files_come_along() {
    let s = set(LONG);
    s.give().await;
    assert!(s.computers.change("ada", Change { sites: Some(vec!["not a site".into()]), ..Default::default() }).await.is_err());
    s.computers.change("ada", Change { network: Some("listed".into()), sites: Some(vec!["https://GitHub.com/x".into()]), ..Default::default() }).await.unwrap();
    for _ in 0..100 {
        tokio::time::sleep(Duration::from_millis(100)).await;
        if s.state().await == "on" {
            break;
        }
    }
    let log = s.log();
    assert!(log.contains("\"--internal\"") && log.contains("CATBOT_SITES=github.com"));
    let state: Value = serde_json::from_str(&std::fs::read_to_string(s.tmp.path().join("state")).unwrap()).unwrap();
    let ada = &state["boxes"]["catbot2-computer-ada"];
    assert_eq!((&ada["network"], &ada["restored"]), (&json!("catbot2-computer-ada-net"), &json!(["notes.txt"])));

    s.computers.change("ada", Change { on: Some(false), ..Default::default() }).await.unwrap();
    let state: Value = serde_json::from_str(&std::fs::read_to_string(s.tmp.path().join("state")).unwrap()).unwrap();
    assert_eq!((&state["boxes"], &state["networks"]), (&json!({}), &json!([])));
}

#[tokio::test]
async fn it_stops_when_idle_but_not_while_watched() {
    let s = set(Duration::from_millis(500));
    s.give().await;
    let (port, watching) = s.computers.screen_port("ada").await.unwrap();
    assert!(port > 0);
    let tidy = tokio::spawn(Arc::clone(&s.computers).keep_tidy());
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_eq!(s.state().await, "on");
    drop(watching);
    tokio::time::sleep(Duration::from_millis(2500)).await;
    assert_eq!(s.state().await, "off");
    tidy.abort();
    assert!(s.call("ada", "computer_run", json!({ "command": "true" })).await.ok, "it wakes when it's needed");
}

#[tokio::test]
async fn the_bot_waits_while_the_person_has_the_computer() {
    let s = set(LONG);
    s.give().await;
    s.computers.hold("ada", true).unwrap();
    let waits = tokio::time::timeout(Duration::from_millis(500), s.call("ada", "computer_run", json!({ "command": "true" }))).await;
    assert!(waits.is_err());
    s.computers.hold("ada", false).unwrap();
    assert!(s.call("ada", "computer_ask_help", json!({ "reason": "sign in" })).await.ok);
    *s.person.0.lock().unwrap() = ApprovalAnswer::Choice { text: "I can't".into() };
    assert!(!s.call("ada", "computer_ask_help", json!({ "reason": "sign in" })).await.ok);
    assert_eq!(s.computers.view().await["computers"][0]["held"], false);
}

#[tokio::test]
async fn reset_throws_the_box_away() {
    let s = set(LONG);
    s.give().await;
    s.computers.reset("ada").await.unwrap();
    assert!(s.log().contains("[\"rm\", \"-f\", \"catbot2-computer-ada\"]"));
    assert_eq!(s.state().await, "off");
    assert!(s.computers.reset("bob").await.is_err());
}
