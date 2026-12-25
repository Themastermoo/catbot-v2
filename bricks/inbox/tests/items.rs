use std::sync::{Arc, Mutex};

use crew_port::stand_in::FakeCrew;
use crew_port::{News, NewsKind, NewsPort};
use inbox::Inbox;
use serde_json::json;
use sql_ledger::SqlLedger;
use turn_port::{ApprovalAsk, ToolContext, ToolProviderPort};
use uuid::Uuid;

fn news(kind: NewsKind, title: &str, key: Option<&str>) -> News {
    News { kind, title: title.into(), body: String::new(), bot_id: None, thread_id: None, key: key.map(Into::into) }
}

fn ask(id: Uuid) -> ApprovalAsk {
    ApprovalAsk {
        ask_id: id,
        turn_id: Uuid::new_v4(),
        thread_id: None,
        bot_id: "scout".into(),
        action_kind: "shell.run".into(),
        summary: "Run ls".into(),
        detail: "ls -la".into(),
        choices: vec![],
    }
}

#[test]
fn a_question_goes_when_answered_and_news_stays_until_read() {
    let crew = FakeCrew::new(&["Scout"]);
    let ledger = Arc::new(Mutex::new(SqlLedger::open_in_memory().unwrap()));
    let inbox = Inbox::new(ledger.clone(), crew.clone()).unwrap();
    inbox.tell(news(NewsKind::News, "Beds watered", None));
    let id = Uuid::new_v4();
    inbox.ask_opened(&ask(id));
    let items = inbox.list(10);
    assert_eq!((items[0].kind, items[0].ask_id, items[0].body.as_str()), (NewsKind::Question, Some(id), "ls -la"));
    assert_eq!(inbox.count(), 2);
    inbox.mark_all_read();
    assert_eq!(inbox.count(), 1, "a question that was read still waits");
    assert!(!inbox.dismiss(items[0].id), "a question has to be answered");
    inbox.ask_closed(id);
    assert_eq!(inbox.list(10).len(), 1);
    assert_eq!(inbox.count(), 0);
    assert!(crew.topics().iter().all(|t| t == "inbox.changed"));
    assert!(!inbox.mark_read(9999));

    // Its turn went with the restart, and so did the question.
    inbox.ask_opened(&ask(Uuid::new_v4()));
    assert_eq!(Inbox::new(ledger, crew).unwrap().list(10).len(), 1);
}

#[test]
fn one_item_for_each_thing_to_fix_and_it_goes_when_well() {
    let inbox = Inbox::new(Arc::new(Mutex::new(SqlLedger::open_in_memory().unwrap())), FakeCrew::new(&[])).unwrap();
    inbox.tell(news(NewsKind::NeedsFixing, "Failed once", Some("job:1")));
    inbox.tell(news(NewsKind::NeedsFixing, "Failed twice", Some("job:1")));
    assert_eq!(inbox.list(10).iter().map(|i| i.title.as_str()).collect::<Vec<_>>(), ["Failed twice"]);
    inbox.tell(news(NewsKind::News, "Worked", Some("job:1")));
    assert_eq!(inbox.list(10).iter().map(|i| i.title.as_str()).collect::<Vec<_>>(), ["Worked"]);
    inbox.tell(news(NewsKind::Review, "Look", Some("review:1")));
    inbox.settle("review:1");
    assert_eq!(inbox.list(10).len(), 1);
}

#[tokio::test]
async fn a_bot_cannot_bury_the_person_in_messages() {
    let inbox = Inbox::new(Arc::new(Mutex::new(SqlLedger::open_in_memory().unwrap())), FakeCrew::new(&["Scout"])).unwrap();
    let ctx = ToolContext {
        bot_id: "scout".into(),
        thread_id: Some(Uuid::new_v4()),
        turn_id: Uuid::new_v4(),
        approval_mode: "default".into(),
        workspace_dir: "/tmp".into(),
    };
    for _ in 0..10 {
        assert!(inbox.call(&ctx, "message_person", &json!({ "text": "Hi" })).await.ok);
    }
    assert!(!inbox.call(&ctx, "message_person", &json!({ "text": "Hi" })).await.ok);
    assert_eq!(inbox.count(), 10);
}
