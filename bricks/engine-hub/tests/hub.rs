//! The choice of who answers, the limits, and setting AIs up, with stand-ins on this computer.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::{Router, body::Body, extract::State, http::StatusCode, response::{IntoResponse, Response}};
use engine_hub::{EngineGroup, EngineHub, FallbackEntry, HubOutcome, HubParts};
use engine_kit::Homes;
use engine_port::{EngineFailure, EngineMessage, EngineSession, EngineTurn, EngineUsage, FailureKind, TurnLinks, UsageSink};
use engine_setup::OpenRouterLogIn;
use serde_json::{Value, json};
use tokio::sync::watch;
use turn_port::{DenyAll, TurnEvent, TurnObserver};
use uuid::Uuid;

#[derive(Default)]
struct Seen(Mutex<Vec<TurnEvent>>);
impl TurnObserver for Seen {
    fn on_event(&self, event: TurnEvent) {
        self.0.lock().unwrap().push(event);
    }
}
impl Seen {
    fn notices(&self) -> Vec<String> {
        self.0.lock().unwrap().iter().filter_map(|e| if let TurnEvent::Notice { text } = e { Some(text.clone()) } else { None }).collect()
    }
}
#[derive(Default)]
struct Book(Mutex<Vec<(String, String, u32)>>);
impl UsageSink for Book {
    fn used(&self, bot: &str, engine: &str, _model: &str, usage: EngineUsage) {
        self.0.lock().unwrap().push((bot.into(), engine.into(), usage.prompt_tokens));
    }
}

/// An API that gives these answers in turn, and counts how often it was asked.
#[derive(Clone)]
struct Api(Arc<Mutex<Vec<(u16, String)>>>, Arc<Mutex<usize>>);
impl Api {
    fn asked(&self) -> usize {
        *self.1.lock().unwrap()
    }
}
async fn api(hub: &EngineHub, id: &str, answers: Vec<(u16, String)>) -> Api {
    async fn answer(State(api): State<Api>) -> Response {
        *api.1.lock().unwrap() += 1;
        let mut answers = api.0.lock().unwrap();
        let (status, text) = if answers.len() > 1 { answers.remove(0) } else { answers[0].clone() };
        (StatusCode::from_u16(status).unwrap(), Body::from(text)).into_response()
    }
    let state = Api(Arc::new(Mutex::new(answers)), Arc::default());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    hub.set_url_override(id, format!("http://{}", listener.local_addr().unwrap()));
    let router = Router::new().fallback(answer).with_state(state.clone());
    tokio::spawn(async move { axum::serve(listener, router).await });
    state
}
fn says(words: &str) -> (u16, String) {
    let line = |v: Value| format!("data: {v}\n\n");
    (200, line(json!({ "choices": [{ "delta": { "content": words }, "finish_reason": "stop" }] })) + &line(json!({ "choices": [], "usage": { "prompt_tokens": 9, "completion_tokens": 2 } })) + "data: [DONE]\n\n")
}
fn error(status: u16, words: &str) -> (u16, String) {
    (status, json!({ "error": { "message": words } }).to_string())
}
fn next(engine: &str) -> FallbackEntry {
    FallbackEntry { engine: engine.into(), model: None }
}

fn hub(dir: &tempfile::TempDir, change: impl FnOnce(&mut HubParts)) -> Arc<EngineHub> {
    let mut parts = HubParts::at(Homes::at(dir.path().join("catbot"), dir.path()));
    parts.retry_wait = Duration::from_millis(20);
    change(&mut parts);
    let hub = EngineHub::with(parts);
    for id in ["openai", "xai", "groq"] {
        hub.set_api_key(id, "sk-test-key-0000").unwrap();
    }
    Arc::new(hub)
}
async fn run(hub: &EngineHub, engine: &str, fallbacks: &[FallbackEntry], session: Option<EngineSession>) -> (Result<HubOutcome, EngineFailure>, Arc<Seen>) {
    let mut turn = EngineTurn::new(Uuid::new_v4(), "bot-1", std::env::temp_dir());
    turn.messages = vec![EngineMessage::user("hi")];
    turn.session = session;
    let seen = Arc::new(Seen::default());
    let (_stop, cancel) = watch::channel(false);
    (hub.run_turn_streaming(engine, turn, fallbacks, TurnLinks::new(seen.clone(), Arc::new(DenyAll), cancel)).await, seen)
}

#[tokio::test]
async fn a_limit_goes_down_the_list_with_a_notice_and_is_remembered() {
    let dir = tempfile::tempdir().unwrap();
    let hub = hub(&dir, |_| {});
    let book = Arc::new(Book::default());
    hub.set_usage_sink(book.clone());
    let own = api(&hub, "openai", vec![error(429, "Rate limit exceeded, try again in 2 hours")]).await;
    let first = api(&hub, "xai", vec![error(402, "You are out of credits. Your quota is gone")]).await;
    let second = api(&hub, "groq", vec![says("Hello from Groq")]).await;
    let list = [next("mistral"), next("gemini"), next("xai"), next("groq")];

    let (done, seen) = run(&hub, "openai", &list, None).await;
    let done = done.unwrap();
    assert_eq!((done.engine_id.as_str(), done.outcome.text.as_str(), done.switched), ("groq", "Hello from Groq", true), "the switch is no part of the reply");
    let notices = seen.notices();
    assert!(notices[0].starts_with("OpenAI API is at its usage limit until ") && notices[0].ends_with("so Grok API (next in line) is answering."), "{notices:?}");
    assert!(notices[1].contains("Groq API (next in line)"));
    assert_eq!(*book.0.lock().unwrap(), [("bot-1".to_string(), "groq".to_string(), 9)]);

    // The next message: its own AI is tried again; a fallback at its limit is passed over.
    run(&hub, "openai", &list, None).await.0.unwrap();
    assert_eq!((own.asked(), first.asked(), second.asked()), (2, 1, 2));
    let limits = hub.limit_lines().await;
    assert_eq!(limits.iter().map(|l| l.engine.as_str()).collect::<Vec<_>>(), ["openai", "xai"]);
    let hours = (limits[0].resets_at.unwrap() - chrono::Utc::now()).num_minutes();
    assert!((118..=120).contains(&hours) && limits[1].resets_at.is_none(), "only what an AI said is shown as said");
    assert!(hub.describe_engine("openai", &[]).unwrap().limited_until.is_some());
}

#[tokio::test]
async fn a_local_bot_stays_on_this_computer_unless_its_list_says_so() {
    let dir = tempfile::tempdir().unwrap();
    let hub = hub(&dir, |_| {});
    hub.set_local_patience(engine_hub::Patience { tries: Some(0), ..Default::default() });
    hub.set_url_override("ollama", "http://127.0.0.1:1".into());
    let online = api(&hub, "openai", vec![says("from the cloud")]).await;
    let (alone, seen) = run(&hub, "ollama", &[], None).await;
    assert_eq!(alone.unwrap_err().kind, FailureKind::Unavailable);
    assert!(online.asked() == 0 && seen.notices().is_empty());
    assert_eq!(run(&hub, "ollama", &[next("openai")], None).await.0.unwrap().engine_id, "openai");
}

#[tokio::test]
async fn an_outage_is_tried_once_more_and_all_failing_says_so() {
    let dir = tempfile::tempdir().unwrap();
    let hub = hub(&dir, |_| {});
    let own = api(&hub, "openai", vec![error(503, "busy"), says("back again"), error(401, "bad key")]).await;
    let (done, seen) = run(&hub, "openai", &[], None).await;
    assert_eq!((done.unwrap().outcome.text.as_str(), own.asked()), ("back again", 2));
    assert!(seen.notices()[0].contains("trying again"));
    api(&hub, "xai", vec![error(401, "no")]).await;
    let failed = run(&hub, "openai", &[next("xai"), next("mistral")], None).await.0.unwrap_err();
    assert_eq!(failed.kind, FailureKind::NotSignedIn);
    assert!(failed.message.contains("Its fallback AIs couldn't answer either") && failed.message.contains("Mistral API isn't set up"), "{failed}");
}

#[tokio::test]
async fn a_bare_question_goes_only_to_an_ai_that_can_be_asked_so() {
    let dir = tempfile::tempdir().unwrap();
    let hub = hub(&dir, |_| {});
    let grok = api(&hub, "xai", vec![says("A name")]).await;
    let mut turn = EngineTurn::new(Uuid::new_v4(), "bot-1", dir.path());
    turn.messages = vec![EngineMessage::user("hi")];
    turn.bare = true;
    let (_stop, cancel) = watch::channel(false);
    let refused = hub.run_turn_streaming("codex", turn.clone(), &[next("xai")], TurnLinks::quiet(cancel.clone())).await.unwrap_err();
    assert!(refused.message.contains("without its tools") && grok.asked() == 0);
    assert_eq!(hub.run_turn_streaming("xai", turn, &[], TurnLinks::quiet(cancel)).await.unwrap().outcome.text, "A name");
}

#[tokio::test]
async fn it_knows_31_ais_shows_no_key_and_lists_an_apis_models() {
    let dir = tempfile::tempdir().unwrap();
    let hub = hub(&dir, |_| {});
    let all = hub.list_engines(&["llama3.1:8b".into()]);
    assert_eq!(all.len(), 31);
    let of = |id: &str| all.iter().find(|e| e.id == id).unwrap();
    assert!(of("claude").group == EngineGroup::Account && !of("claude").installed && of("ollama").ready && of("openai").ready);
    assert!(of("antigravity").can_install && of("claude").can_install && !of("openai").can_install);
    assert!(!serde_json::to_string(&all).unwrap().contains("sk-test-key"));
    assert!(hub.set_api_key("claude", "sk-test-key-0000").is_err());

    let listed = json!({ "data": [{ "id": "gpt-5" }, { "id": "text-embedding-3" }] }).to_string();
    let openai = api(&hub, "openai", vec![(200, listed)]).await;
    let built_in = hub.list_models("openai", false, false).await.unwrap();
    assert!(built_in.from == "built-in" && openai.asked() == 0);
    let asked = hub.list_models("openai", true, false).await.unwrap();
    assert_eq!((asked.from, asked.models.len(), asked.models[0].efforts[0].as_str()), ("api", 1, "minimal"));
    hub.list_models("openai", true, false).await.unwrap();
    assert_eq!(openai.asked(), 1, "a list that is known isn't asked for again");
    let none = hub.list_models("mistral", true, false).await.unwrap();
    assert!(none.from == "built-in" && none.error.is_some() && !none.models.is_empty());
}

#[cfg(unix)]
mod programs {
    use super::*;
    use std::path::PathBuf;

    fn script(dir: &tempfile::TempDir, name: &str, text: &str) -> PathBuf {
        let path = dir.path().join(name);
        std::fs::write(&path, format!("#!/bin/sh\n{text}\n")).unwrap();
        std::fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        path
    }
    async fn until(mut done: impl FnMut() -> bool) {
        tokio::time::timeout(Duration::from_secs(20), async { while !done() { tokio::time::sleep(Duration::from_millis(20)).await } }).await.expect("in time");
    }

    /// A program that has lost its conversation, and one that ran something before it failed.
    #[tokio::test]
    async fn a_conversation_that_fails_starts_again_but_not_after_a_step() {
        let dir = tempfile::tempdir().unwrap();
        let claude = r#"echo x >> "$(dirname "$0")/runs"
read line
case "$*" in
  *--resume\ step*) echo '{"type":"assistant","message":{"content":[{"type":"tool_use","id":"t","name":"Bash","input":{"command":"ls"}}]}}'; echo '{"type":"result","is_error":true,"result":"odd trouble"}';;
  *--resume*) echo '{"type":"result","is_error":true,"result":"odd trouble"}';;
  *) echo '{"type":"result","is_error":false,"result":"fresh","session_id":"new-1"}';;
esac"#;
        let program = script(&dir, "claude", claude);
        let hub = hub(&dir, |p| { p.homes.programs.insert("claude".into(), program); });
        let runs = || std::fs::read_to_string(dir.path().join("runs")).unwrap().lines().count();
        let session = |id: &str| Some(EngineSession { engine_id: "claude".into(), id: id.into() });
        let done = run(&hub, "claude", &[], session("old")).await.0.unwrap();
        assert_eq!((done.outcome.text.as_str(), done.outcome.session, runs()), ("fresh", session("new-1"), 2));
        assert!(run(&hub, "claude", &[], session("step")).await.0.is_err());
        assert_eq!(runs(), 3, "what it already did isn't done twice");
        // Another AI's session isn't given to it.
        let other = Some(EngineSession { engine_id: "codex".into(), id: "th-1".into() });
        assert_eq!(run(&hub, "claude", &[], other).await.0.unwrap().outcome.text, "fresh");
    }

    #[tokio::test]
    async fn an_ai_is_installed_and_signed_in_from_catbot() {
        let dir = tempfile::tempdir().unwrap();
        let opened = Arc::new(Mutex::new(Vec::new()));
        let bin = dir.path().join(".local/bin");
        // The "installer" makes a kimi whose login wants a code.
        let made = script(&dir, "kimi-made", "echo 'Open https://kimi.example/device and paste the code here'\nread code\n[ \"$code\" = good-code ] || { echo 'wrong code'; exit 1; }");
        let line = format!("echo getting kimi; mkdir -p {0} && cp {1} {0}/kimi", bin.display(), made.display());
        let pages = opened.clone();
        let hub = hub(&dir, |p| {
            p.install_lines = HashMap::from([("kimi".into(), line), ("cursor".into(), "echo no room >&2; exit 1".into())]);
            p.open_page = Arc::new(move |url| pages.lock().unwrap().push(url.to_string()));
        });
        assert!(hub.start_login("kimi", None).await.unwrap_err().to_string().contains("Install Kimi Code first"));
        assert_eq!(hub.install_state("kimi").unwrap().state, "idle");
        assert_eq!(hub.start_install("kimi").unwrap().state, "installing");
        until(|| hub.install_state("kimi").unwrap().state != "installing").await;
        assert_eq!(hub.install_state("kimi").unwrap().state, "installed");
        hub.start_install("cursor").unwrap();
        until(|| hub.install_state("cursor").unwrap().state == "failed").await;
        assert!(hub.install_state("cursor").unwrap().error.unwrap().contains("no room"));

        let login = hub.start_login("kimi", None).await.unwrap();
        assert_eq!((login.url.as_deref(), login.asks_code), (Some("https://kimi.example/device"), true));
        assert_eq!(*opened.lock().unwrap(), ["https://kimi.example/device"]);
        assert!(hub.submit_login_code(login.login_id, "two words").await.is_err());
        hub.submit_login_code(login.login_id, "good-code").await.unwrap();
        until(|| hub.login_status(login.login_id).unwrap().status != "waiting_for_browser").await;
        assert_eq!(hub.login_status(login.login_id).unwrap().status, "signed_in");
        assert_eq!(hub.describe_engine("kimi", &[]).unwrap().signed_in, Some(true));

        let wrong = hub.start_login("kimi", None).await.unwrap();
        hub.submit_login_code(wrong.login_id, "bad-code").await.unwrap();
        until(|| hub.login_status(wrong.login_id).unwrap().status == "failed").await;
        assert!(hub.login_status(wrong.login_id).unwrap().error.unwrap().contains("wrong code"));
    }

    /// Antigravity from nothing to an answer, on V1's stand-in for it.
    #[tokio::test]
    async fn antigravity_is_downloaded_signed_in_with_google_and_answers() {
        let dir = tempfile::tempdir().unwrap();
        let fake = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../engine-acp/tests/fake-acp.py");
        let program = format!("#!/bin/sh\nFAKE_ACP_GOOGLE=1 exec python3 {} \"$@\"\n", fake.display());
        let sha256 = { use sha2::Digest; format!("{:x}", sha2::Sha256::digest(program.as_bytes())) };
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/agy", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, Router::new().fallback(move || async move { program })).await });
        let command = if cfg!(windows) { "antigravity.exe" } else { "antigravity" };
        let source = engine_setup::Source { url, sha256, program: command.into(), pack: engine_setup::Pack::Plain };
        let hub = hub(&dir, |p| p.downloads = HashMap::from([("antigravity".into(), source)]));
        hub.start_install("antigravity").unwrap();
        until(|| hub.install_state("antigravity").unwrap().state != "installing").await;
        assert_eq!(hub.install_state("antigravity").unwrap().error, None);
        assert_eq!(hub.describe_engine("antigravity", &[]).unwrap().signed_in, Some(false));

        let login = hub.start_login("antigravity", None).await.unwrap();
        assert!(login.url.unwrap().starts_with("https://accounts.google.com/") && login.asks_code);
        hub.submit_login_code(login.login_id, "4/right-code").await.unwrap();
        until(|| hub.login_status(login.login_id).unwrap().status == "signed_in").await;
        let models = hub.list_models("antigravity", true, false).await.unwrap();
        assert_eq!((models.from, models.models.iter().map(|m| m.id.as_str()).collect::<Vec<_>>()), ("program", vec!["", "fake-pro", "fake-flash"]));
        assert_eq!(run(&hub, "antigravity", &[], None).await.0.unwrap().outcome.text, "Echo: hi (resumed)", "it has no instructions here");
        assert!(!dir.path().join(".gemini").exists());
    }
}

#[tokio::test]
async fn openrouter_logs_in_and_its_key_is_kept() {
    let dir = tempfile::tempdir().unwrap();
    let router = Router::new().fallback(|| async { axum::Json(json!({ "key": "sk-or-v1-abcd1234" })) });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, router).await });
    let hub = hub(&dir, |p| p.openrouter = OpenRouterLogIn::at(&url));
    assert!(hub.start_login("openrouter", None).await.is_err(), "only where the browser can come back");
    let login = hub.start_login("openrouter", Some("http://localhost:8798/back")).await.unwrap();
    let page = login.url.unwrap();
    let state = page.split("state=").nth(1).unwrap().split('&').next().unwrap();
    assert!(hub.openrouter_back("code", "a stranger's").await.is_err());
    assert_eq!(hub.login_status(login.login_id).unwrap().status, "waiting_for_browser");
    hub.openrouter_back("code", state).await.unwrap();
    assert_eq!(hub.login_status(login.login_id).unwrap().status, "signed_in");
    assert_eq!(hub.describe_engine("openrouter", &[]).unwrap().key_last4.as_deref(), Some("••••1234"));
}
