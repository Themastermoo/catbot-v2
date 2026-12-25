//! Against a stand-in for Composio.

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use axum::{Json, Router, extract::Request, http::StatusCode};
use composio_client::ComposioApps;
use keys_port::MemoryKeys;
use serde_json::{Value, json};
use sql_ledger::SqlLedger;
use turn_port::{ApprovalAnswer, ApprovalAsk, ApprovalAskPort, ToolContext, ToolProviderPort};
use uuid::Uuid;

struct Person(Mutex<bool>, Mutex<Vec<ApprovalAsk>>);
#[async_trait]
impl ApprovalAskPort for Person {
    async fn ask(&self, ask: ApprovalAsk) -> ApprovalAnswer {
        self.1.lock().unwrap().push(ask);
        if *self.0.lock().unwrap() { ApprovalAnswer::AllowOnce } else { ApprovalAnswer::Deny { reason: None } }
    }
}

async fn composio() -> (String, Arc<Mutex<Vec<String>>>) {
    let calls: Arc<Mutex<Vec<String>>> = Arc::default();
    let seen = Arc::clone(&calls);
    let app = Router::new().fallback(move |req: Request| async move {
        let path = req.uri().path().to_string();
        let query = req.uri().query().unwrap_or_default().to_string();
        let line = format!("{} {path}", req.method());
        if req.headers().get("x-api-key").is_none_or(|k| k != "ak_good_1234") {
            return (StatusCode::UNAUTHORIZED, Json(json!({})));
        }
        seen.lock().unwrap().push(line.clone());
        let tool = |slug: &str, app: &str| json!({ "slug": slug, "toolkit": { "slug": app }, "tags": [], "description": "d", "input_parameters": { "type": "object" } });
        let body: Value = match line.as_str() {
            "POST /api/v3/tool_router/session" => json!({ "session_id": "trs_1" }),
            "POST /api/v3/tool_router/session/trs_1/link" => json!({ "redirect_url": "https://composio.test/l", "connected_account_id": "ca_1" }),
            "GET /api/v3/connected_accounts" => json!({ "items": [{ "id": "ca_1", "alias": "home", "status": "ACTIVE", "toolkit": { "slug": "gmail" } }] }),
            "GET /api/v3.1/tools" if query.contains("SLACK") => json!({ "items": [tool("SLACK_LIST_CHANNELS", "slack")] }),
            "GET /api/v3.1/tools" => json!({ "items": [tool("GMAIL_FETCH_EMAILS", "gmail"), tool("GMAIL_SEND_EMAIL", "gmail")] }),
            _ if path.starts_with("/api/v3.1/tools/execute/") => json!({ "successful": true, "data": { "ran": path } }),
            _ => return (StatusCode::NOT_FOUND, Json(json!({ "message": "no such thing" }))),
        };
        (StatusCode::OK, Json(body))
    });
    let door = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", door.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(door, app).await });
    (base, calls)
}

fn ctx(bot: &str) -> ToolContext {
    ToolContext { bot_id: bot.into(), thread_id: None, turn_id: Uuid::new_v4(), approval_mode: "default".into(), workspace_dir: std::env::temp_dir() }
}

#[tokio::test]
async fn a_chosen_bot_reads_at_once_and_writes_after_a_yes() {
    let (base, calls) = composio().await;
    let person = Arc::new(Person(Mutex::new(false), Mutex::default()));
    let ledger = Arc::new(Mutex::new(SqlLedger::open_in_memory().unwrap()));
    let c = ComposioApps::new(ledger, Arc::new(MemoryKeys::default()), person.clone(), reqwest::Client::new(), &base).unwrap();
    assert!(c.connect_key("ck_mine").await.unwrap_err().contains("personal"));
    assert!(c.connect_key("ak_wrong").await.unwrap_err().contains("didn't accept"));
    assert_eq!(c.view().await.unwrap()["connected"], false, "a refused key isn't kept");
    c.connect_key("ak_good_1234").await.unwrap();
    assert_eq!(c.connect_app("gmail", Some("Gmail"), None).await.unwrap()["redirect_url"], "https://composio.test/l");
    assert!(c.tools(&ctx("ada")).await.is_empty(), "nobody has it until the person ticks them");
    c.set_bots("gmail", &["ada".into()]).unwrap();
    assert_eq!(c.tools(&ctx("ada")).await.len(), 3);
    let view = c.view().await.unwrap();
    assert!(view["key"] == "••••1234" && !view.to_string().contains("ak_good"));

    let found = c.call(&ctx("ada"), "app_tools_find", &json!({ "app": "gmail" })).await.text;
    assert!(found.contains("GMAIL_FETCH_EMAILS (reads)") && found.contains("GMAIL_SEND_EMAIL (asks first)"), "{found}");
    let run = |bot: &'static str, tool: &'static str| {
        let c = &c;
        async move { c.call(&ctx(bot), "app_tool_run", &json!({ "tool": tool, "arguments": { "to": "ann" } })).await }
    };
    assert!(run("ada", "GMAIL_FETCH_EMAILS").await.ok);
    assert!(person.1.lock().unwrap().is_empty());
    let sends = || calls.lock().unwrap().iter().filter(|l| l.ends_with("GMAIL_SEND_EMAIL")).count();
    assert!(!run("ada", "GMAIL_SEND_EMAIL").await.ok);
    assert_eq!(sends(), 0);
    *person.0.lock().unwrap() = true;
    assert!(run("ada", "GMAIL_SEND_EMAIL").await.ok);
    assert_eq!(sends(), 1);
    let asked = person.1.lock().unwrap()[1].clone();
    assert!(asked.detail.contains("Account: home") && asked.detail.contains("\"to\": \"ann\""), "{}", asked.detail);

    assert!(!run("bob", "GMAIL_FETCH_EMAILS").await.ok);
    assert!(run("ada", "SLACK_LIST_CHANNELS").await.text.contains("may not use slack"));
    assert!(!run("ada", "../../v3/connected_accounts").await.ok, "a name can't reach another path");
}
