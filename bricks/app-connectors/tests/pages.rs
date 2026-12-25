use std::sync::{Arc, Mutex};

use app_connectors::{PageTools, SqliteAppConnectors};
use async_trait::async_trait;
use serde_json::json;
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

#[tokio::test]
async fn a_bot_publishes_changes_and_takes_down_its_own_pages_after_a_yes() {
    let tmp = tempfile::tempdir().unwrap();
    let ledger = Arc::new(Mutex::new(SqlLedger::open_in_memory().unwrap()));
    let pages = Arc::new(SqliteAppConnectors::new(ledger, tmp.path().join("pages")).unwrap());
    let person = Arc::new(Person(Mutex::new(false), Mutex::default()));
    let tools = PageTools::new(Arc::clone(&pages), person.clone());
    let ctx = |bot: &str| ToolContext { bot_id: bot.into(), thread_id: None, turn_id: Uuid::new_v4(), approval_mode: "default".into(), workspace_dir: tmp.path().into() };
    let page = |html: &str| json!({ "slug": "garden", "title": "Garden", "html": html });

    assert!(!tools.call(&ctx("ada"), "page_publish", &page("<h1>Beds</h1>")).await.ok);
    assert!(pages.get_published_page("garden").is_err(), "a no publishes nothing");
    assert!(person.1.lock().unwrap()[0].detail.contains("<h1>Beds</h1>"), "the card shows the whole page");

    *person.0.lock().unwrap() = true;
    assert!(tools.call(&ctx("ada"), "page_publish", &page("<h1>Beds</h1>")).await.ok);
    assert!(tools.call(&ctx("ada"), "page_publish", &page("<h1>Beds 2</h1>")).await.ok);
    assert_eq!(pages.get_published_page("garden").unwrap().body, "<h1>Beds 2</h1>");
    assert!(person.1.lock().unwrap()[2].summary.starts_with("Change"));

    assert!(!tools.call(&ctx("bob"), "page_publish", &page("mine now")).await.ok);
    assert!(!tools.call(&ctx("bob"), "page_take_down", &json!({ "slug": "garden" })).await.ok);
    assert!(!tools.call(&ctx("ada"), "page_publish", &json!({ "slug": "../x", "title": "", "html": "x" })).await.ok);
    assert_eq!(person.1.lock().unwrap().len(), 3, "what can't be done isn't asked about");

    assert!(tools.call(&ctx("ada"), "page_take_down", &json!({ "slug": "garden" })).await.ok);
    assert!(pages.get_published_page("garden").is_err() && !tmp.path().join("pages/garden.html").exists());
}
