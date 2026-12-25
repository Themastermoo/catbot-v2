use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use axum::{Json, Router, extract::Request, routing::post};
use base64::Engine as _;
use picture_maker::{Access, ApiDrawer, Change, Drawer, Drawn, PictureTools, Pictures};
use serde_json::{Value, json};
use sql_ledger::SqlLedger;
use turn_port::{ApprovalAnswer, ApprovalAsk, ApprovalAskPort, ToolContext, ToolProviderPort};
use uuid::Uuid;

struct Person(Mutex<ApprovalAnswer>, Mutex<Vec<ApprovalAsk>>);
#[async_trait]
impl ApprovalAskPort for Person {
    async fn ask(&self, ask: ApprovalAsk) -> ApprovalAnswer {
        self.1.lock().unwrap().push(ask);
        self.0.lock().unwrap().clone()
    }
}

/// Draws a dot, and says for whom.
struct Dot(&'static str, Mutex<Vec<String>>);
#[async_trait]
impl Drawer for Dot {
    fn id(&self) -> &str {
        self.0
    }
    fn label(&self, model: Option<&str>) -> Option<String> {
        Some(format!("{} · {}", self.0, model.unwrap_or("usual")))
    }
    async fn draw(&self, _: &str, _: Option<&str>, prompt: &str) -> Result<Drawn, String> {
        self.1.lock().unwrap().push(prompt.into());
        if prompt.contains("bad") { Err("no ink".into()) } else { Ok(Drawn::Bytes { mime: "image/png".into(), bytes: b"\x89PNG".into() }) }
    }
}

fn ctx() -> ToolContext {
    ToolContext { bot_id: "ada".into(), thread_id: Some(Uuid::new_v4()), turn_id: Uuid::new_v4(), approval_mode: "default".into(), workspace_dir: std::env::temp_dir() }
}

#[tokio::test]
async fn the_person_says_who_draws_and_the_picture_is_kept() {
    let ledger = Arc::new(Mutex::new(SqlLedger::open_in_memory().unwrap()));
    let kept: Arc<Mutex<Vec<String>>> = Arc::default();
    let told: Arc<Mutex<Vec<String>>> = Arc::default();
    let (k, t) = (Arc::clone(&kept), Arc::clone(&told));
    let pictures = Arc::new(
        Pictures::new(
            Arc::clone(&ledger),
            Arc::new(move |name, _, _| {
                k.lock().unwrap().push(name.into());
                Ok(Uuid::new_v4())
            }),
            Arc::new(move |p| t.lock().unwrap().push(p.state.clone())),
        )
        .unwrap(),
    );
    let person = Arc::new(Person(Mutex::new(ApprovalAnswer::Deny { reason: None }), Mutex::default()));
    let tools = PictureTools::new(Arc::clone(&pictures), person.clone());
    assert!(tools.tools(&ctx()).await.is_empty(), "nobody can draw yet");
    let (pen, ink) = (Arc::new(Dot("pen", Mutex::default())), Arc::new(Dot("ink", Mutex::default())));
    pictures.add_drawer(pen.clone());
    pictures.add_drawer(ink.clone());

    let ask = json!({ "prompt": "a red barn" });
    assert!(!tools.call(&ctx(), "picture_make", &ask).await.ok && pen.1.lock().unwrap().is_empty());
    assert_eq!(person.1.lock().unwrap()[0].choices, ["pen · usual", "ink · usual"]);
    *person.0.lock().unwrap() = ApprovalAnswer::Choice { text: "ink · usual".into() };
    let made = tools.call(&ctx(), "picture_make", &ask).await;
    assert!(made.ok && made.assets.len() == 1 && ink.1.lock().unwrap().len() == 1);
    assert_eq!(*kept.lock().unwrap(), ["picture-a-red-barn.png"]);
    assert_eq!(*told.lock().unwrap(), ["drawing", "done"]);
    *person.0.lock().unwrap() = ApprovalAnswer::Choice { text: "make it blue".into() };
    assert!(tools.call(&ctx(), "picture_make", &ask).await.text.contains("make it blue"));

    // With one chosen in the settings, the question is only yes or no.
    pictures.change(Change { drawer: Some("pen".into()), models: Some([("pen".to_string(), "fine".to_string())].into()), ..Default::default() }).unwrap();
    assert!(pictures.change(Change { drawer: Some("brush".into()), ..Default::default() }).is_err());
    *person.0.lock().unwrap() = ApprovalAnswer::AllowOnce;
    assert!(tools.call(&ctx(), "picture_make", &json!({ "prompt": "bad" })).await.text.contains("pen · fine couldn't draw it: no ink"));
    assert!(person.1.lock().unwrap().last().unwrap().choices.is_empty());

    // The person's own /image asks nobody.
    let (started, work) = pictures.start("ada", None, "a fox", None).unwrap();
    assert_eq!((started.state.as_str(), work.await.unwrap().state.as_str()), ("drawing", "done"));

    ledger.lock().unwrap().connection().execute("UPDATE pictures_made SET state = 'drawing' WHERE prompt = 'a fox'", []).unwrap();
    let again = Pictures::new(ledger, Arc::new(|_, _, _| Err(String::new())), Arc::new(|_| {})).unwrap();
    assert_eq!(again.list().unwrap()[0].state, "failed", "cut off by a restart");
}

#[tokio::test]
async fn an_api_draws_with_the_key_and_a_strange_address_is_not_fetched() {
    let app = Router::new().route(
        "/v1/images/generations",
        post(|req: Request| async move {
            assert_eq!(req.headers()["authorization"], "Bearer sk-test-1234");
            let body: Value = serde_json::from_slice(&axum::body::to_bytes(req.into_body(), 10_000).await.unwrap()).unwrap();
            let png = base64::engine::general_purpose::STANDARD.encode(b"\x89PNG....");
            match body["prompt"].as_str().unwrap() {
                "sly" => (axum::http::StatusCode::OK, Json(json!({ "data": [{ "url": "http://192.168.0.1/admin" }] }))),
                "text" => (axum::http::StatusCode::OK, Json(json!({ "data": [{ "b64_json": "aGVsbG8=" }] }))),
                "refuse" => (axum::http::StatusCode::UNAUTHORIZED, Json(json!({ "error": { "message": "bad key sk-test-1234" } }))),
                _ => (axum::http::StatusCode::OK, Json(json!({ "data": [{ "b64_json": png }] }))),
            }
        }),
    );
    let door = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1", door.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(door, app).await });
    let none = ApiDrawer::xai(Arc::new(|| None), reqwest::Client::new());
    assert!(none.label(None).is_none(), "no key, no offer");
    let openai = ApiDrawer::openai(Arc::new(move || Some(Access { url: url.clone(), key: "sk-test-1234".into() })), reqwest::Client::new());
    assert!(matches!(openai.draw("ada", None, "a fox").await, Ok(Drawn::Bytes { mime, .. }) if mime == "image/png"));
    let why = async |prompt: &str| openai.draw("ada", None, prompt).await.err().unwrap();
    assert!(why("sly").await.contains("won't fetch"));
    assert!(why("text").await.contains("isn't a picture"));
    assert!(!why("refuse").await.contains("sk-test"));
}
