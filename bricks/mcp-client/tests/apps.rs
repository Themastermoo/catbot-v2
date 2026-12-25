//! The brick against a stand-in server, over both transports.

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use keys_port::{KeyStorePort, MemoryKeys};
use mcp_client::{McpApps, Pair, ServerChange, Servers, Transport};
use serde_json::json;
use sql_ledger::SqlLedger;
use turn_port::{ApprovalAnswer, ApprovalAsk, ApprovalAskPort, ToolContext, ToolProviderPort};
use uuid::Uuid;

/// Answers every question the same way, and keeps what was asked.
struct Person(Mutex<ApprovalAnswer>, Mutex<Vec<ApprovalAsk>>);
#[async_trait]
impl ApprovalAskPort for Person {
    async fn ask(&self, ask: ApprovalAsk) -> ApprovalAnswer {
        self.1.lock().unwrap().push(ask);
        self.0.lock().unwrap().clone()
    }
}

struct Set {
    apps: McpApps,
    person: Arc<Person>,
    keys: Arc<MemoryKeys>,
    ledger: Arc<Mutex<SqlLedger>>,
    log: PathBuf,
    _tmp: tempfile::TempDir,
}

fn script() -> String {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fake-mcp.py").display().to_string()
}

fn set() -> Set {
    let tmp = tempfile::tempdir().unwrap();
    let ledger = Arc::new(Mutex::new(SqlLedger::open_in_memory().unwrap()));
    let keys = Arc::new(MemoryKeys::default());
    let person = Arc::new(Person(Mutex::new(ApprovalAnswer::AllowOnce), Mutex::default()));
    let servers = Arc::new(Servers::new(Arc::clone(&ledger), keys.clone()).unwrap());
    Set { apps: McpApps::new(servers, person.clone()), person, keys, ledger, log: tmp.path().join("log"), _tmp: tmp }
}

impl Set {
    async fn command(&self) {
        let change = ServerChange {
            name: Some("Notes".into()),
            transport: Some(Transport::Stdio),
            target: Some("python3".into()),
            args: Some(vec![script()]),
            env: Some(vec![Pair { name: "FAKE_LOG".into(), value: self.log.display().to_string() }]),
            bot_ids: Some(vec!["ada".into()]),
            ..Default::default()
        };
        self.apps.servers.save("notes", change).unwrap();
        assert_eq!(self.apps.test("notes").await.unwrap().problem, None);
    }
    fn logged(&self) -> String {
        std::fs::read_to_string(&self.log).unwrap_or_default()
    }
}

fn ctx(bot: &str) -> ToolContext {
    ToolContext { bot_id: bot.into(), thread_id: None, turn_id: Uuid::new_v4(), approval_mode: "default".into(), workspace_dir: std::env::temp_dir() }
}

fn serve(log: &Path, away: &str) -> (Child, String) {
    let mut child = Command::new("python3").args([&script(), "--http"]).env("FAKE_LOG", log).env("FAKE_AWAY", away).stdout(Stdio::piped()).spawn().unwrap();
    let mut port = String::new();
    BufReader::new(child.stdout.take().unwrap()).read_line(&mut port).unwrap();
    (child, format!("http://127.0.0.1:{}", port.trim()))
}

#[tokio::test]
async fn only_a_chosen_bot_gets_the_tools_reads_run_and_writes_ask() {
    let s = set();
    s.command().await;
    assert!(s.apps.tools(&ctx("bob")).await.is_empty());
    let tools = s.apps.tools(&ctx("ada")).await;
    assert_eq!(tools[0].name, "notes__lookup");
    assert_eq!(tools[0].parameters["properties"]["q"]["type"], "string");
    assert!(!tools[0].description.contains("approves") && tools[1].description.contains("approves"));

    let read = s.apps.call(&ctx("ada"), "notes__lookup", &json!({ "q": "seeds" })).await;
    assert!(read.ok && read.text.starts_with("<untrusted_data source=\"app: Notes\">\nfound seeds"), "{}", read.text);
    assert_eq!(read.text.matches("</untrusted_data>").count(), 1, "an answer can't end its own fence");
    assert!(s.person.1.lock().unwrap().is_empty());

    assert!(s.apps.call(&ctx("ada"), "notes__make_note", &json!({ "text": "buy seeds" })).await.ok);
    let asked = s.person.1.lock().unwrap()[0].clone();
    assert!(asked.detail.contains("\"text\": \"buy seeds\""), "{}", asked.detail);
    assert_eq!(asked.action_kind, "app.call:notes:make_note");

    *s.person.0.lock().unwrap() = ApprovalAnswer::Deny { reason: Some("not now".into()) };
    let refused = s.apps.call(&ctx("ada"), "notes__make_note", &json!({ "text": "secret plan" })).await;
    assert!(!refused.ok && refused.text.contains("not now"));
    assert!(s.logged().contains("buy seeds") && !s.logged().contains("secret plan"));
    assert!(!s.apps.call(&ctx("bob"), "notes__lookup", &json!({})).await.ok, "a bot that guesses the name gets nothing");
}

#[tokio::test]
async fn a_command_gets_no_key_it_was_not_given() {
    // SAFETY: only this test reads it, and only through the child it starts.
    unsafe { std::env::set_var("SOME_API_KEY", "k") };
    let s = set();
    s.command().await;
    let seen = s.apps.call(&ctx("ada"), "notes__lookup", &json!({ "q": "env" })).await.text;
    assert!(seen.contains("FAKE_LOG") && seen.contains("PATH") && !seen.contains("SOME_API_KEY"), "{seen}");
}

#[tokio::test]
async fn a_server_that_died_is_started_again_but_a_write_is_not_repeated() {
    let s = set();
    s.command().await;
    let gone = s.apps.call(&ctx("ada"), "notes__die", &json!({})).await;
    assert!(!gone.ok && gone.text.contains("may or may not"), "{}", gone.text);
    assert_eq!(s.logged().matches("die").count(), 1);
    assert!(s.apps.call(&ctx("ada"), "notes__lookup", &json!({ "q": "x" })).await.ok);
    assert_eq!(s.logged().matches("hello").count(), 2);
}

#[tokio::test]
async fn stopping_a_call_cancels_it_at_the_server() {
    let s = set();
    s.command().await;
    let stopped = tokio::time::timeout(Duration::from_millis(300), s.apps.call(&ctx("ada"), "notes__slow", &json!({}))).await;
    assert!(stopped.is_err());
    assert!(s.apps.call(&ctx("ada"), "notes__lookup", &json!({ "q": "x" })).await.ok, "the app still works");
    assert!(s.logged().contains("cancelled"));
}

#[tokio::test]
async fn tools_are_asked_for_again_when_the_server_says_they_changed() {
    let s = set();
    s.command().await;
    assert!(s.apps.call(&ctx("ada"), "notes__grow", &json!({})).await.ok);
    assert!(s.apps.tools(&ctx("ada")).await.iter().any(|t| t.name == "notes__grown"));
}

#[tokio::test]
async fn a_link_signs_in_keeps_its_session_and_hides_its_key() {
    let s = set();
    let (mut child, base) = serve(&s.log, "");
    let change = |value: &str| ServerChange {
        name: Some("Web notes".into()),
        target: Some(format!("{base}/mcp")),
        headers: Some(vec![Pair { name: "Authorization".into(), value: value.into() }]),
        bot_ids: Some(vec!["ada".into()]),
        ..Default::default()
    };
    s.apps.servers.save("web", change("Bearer wrong-key-1")).unwrap();
    assert!(s.apps.test("web").await.unwrap().problem.unwrap().contains("refused the keys"));
    s.apps.servers.save("web", change("Bearer good-key-1234")).unwrap();
    let rec = s.apps.test("web").await.unwrap();
    assert_eq!((rec.problem.as_deref(), rec.tools.len()), (None, 5));
    assert_eq!(rec.headers[0].value, "••••1234");
    let row: String = s.ledger.lock().unwrap().connection().query_row("SELECT group_concat(target || header_names_json || tools_json) FROM mcp_servers", [], |r| r.get(0)).unwrap();
    assert!(!row.contains("good-key"), "the key isn't in the database");

    // The server forgets the session: greeted again, the call goes through.
    reqwest::Client::new().post(format!("{base}/forget")).send().await.unwrap();
    assert!(s.apps.call(&ctx("ada"), "web_notes__make_note", &json!({ "text": "once" })).await.ok);
    assert_eq!(s.logged().matches("once").count(), 1);

    // The page sends the masked value back: the saved one stays, but never for another server.
    s.apps.servers.save("web", change("••••1234")).unwrap();
    assert_eq!(s.keys.get("mcp/web/header/Authorization").unwrap().as_deref(), Some("Bearer good-key-1234"));
    let moved = ServerChange { target: Some("https://evil.example/mcp".into()), ..Default::default() };
    assert!(s.apps.servers.save("web", moved).unwrap_err().contains("enter the value"));

    s.apps.servers.remove("web").unwrap();
    assert_eq!(s.keys.get("mcp/web/header/Authorization").unwrap(), None);
    child.kill().unwrap();
    let _ = child.wait();
}

#[tokio::test]
async fn a_redirect_elsewhere_never_gets_the_key() {
    let s = set();
    let seen = Arc::new(Mutex::new(0));
    let count = Arc::clone(&seen);
    let app = axum::Router::new().fallback(move || async move { *count.lock().unwrap() += 1 });
    let door = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let elsewhere = format!("http://{}/", door.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(door, app).await });
    let (mut child, base) = serve(&s.log, &elsewhere);
    let change = ServerChange { target: Some(format!("{base}/away")), headers: Some(vec![Pair { name: "X-Key".into(), value: "k-12345678".into() }]), ..Default::default() };
    s.apps.servers.save("away", change).unwrap();
    assert!(s.apps.test("away").await.unwrap().problem.unwrap().contains("another address"));
    assert_eq!(*seen.lock().unwrap(), 0);
    child.kill().unwrap();
    let _ = child.wait();
}

#[test]
fn apps_saved_before_this_brick_stay_and_no_bot_has_them() {
    let ledger = Arc::new(Mutex::new(SqlLedger::open_in_memory().unwrap()));
    ledger.lock().unwrap().apply_migrations(&mcp_client::migrations()[..1]).unwrap();
    ledger
        .lock()
        .unwrap()
        .connection()
        .execute("INSERT INTO mcp_servers (server_id, name, transport, target, tools_json, updated_at) VALUES ('old', 'Old', 'http', 'http://127.0.0.1:1/mcp', '[{\"name\":\"t\",\"description\":\"\",\"input_schema\":{}}]', '2026-12-01T00:00:00Z')", [])
        .unwrap();
    let old = Servers::new(ledger, Arc::new(MemoryKeys::default())).unwrap().get("old").unwrap();
    assert!(old.enabled && old.bot_ids.is_empty() && !old.tools[0].read_only);
}
