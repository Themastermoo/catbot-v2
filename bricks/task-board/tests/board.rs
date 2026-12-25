use std::sync::{Arc, Mutex};

use crew_port::stand_in::{Act, FakeCrew, say, until};
use crew_port::NewsKind;
use serde_json::json;
use sql_ledger::SqlLedger;
use task_board::{State, Status, TaskBoard};
use turn_port::{ToolContext, ToolProviderPort};
use uuid::Uuid;

fn setup() -> (Arc<FakeCrew>, Arc<Mutex<SqlLedger>>, TaskBoard) {
    let crew = FakeCrew::new(&["Scout", "Kiwi"]);
    let ledger = Arc::new(Mutex::new(SqlLedger::open_in_memory().unwrap()));
    let board = TaskBoard::new(ledger.clone(), crew.links()).unwrap();
    (crew, ledger, board)
}

fn ctx(bot: &str, thread: Option<Uuid>) -> ToolContext {
    ToolContext { bot_id: bot.into(), thread_id: thread, turn_id: Uuid::new_v4(), approval_mode: "default".into(), workspace_dir: "/tmp".into() }
}

#[tokio::test]
async fn a_bot_takes_its_tasks_one_at_a_time_and_passes_results_on() {
    let (crew, _, board) = setup();
    crew.will("scout", vec![say("Seeds bought."), say("Planted.")]);
    let one = board.add(&json!({ "title": "Buy seeds", "bot_id": "scout" }), "person", 0).unwrap();
    let two = board.add(&json!({ "title": "Plant", "bot_id": "scout", "after": [one.id], "notes": "Row 3" }), "person", 0).unwrap();
    assert_eq!((one.status, two.state), (Status::Doing, State::Waiting));
    until("both done", || board.list().iter().all(|t| t.status == Status::Done)).await;
    let turns = crew.turns_of("scout");
    assert!(turns[1].text.contains("Seeds bought.") && turns[1].text.contains("Row 3"));
    assert_ne!(turns[0].thread_id, turns[1].thread_id);
    assert_eq!(*crew.most_at_once.lock().unwrap(), 1);
    assert_eq!(board.get(two.id).unwrap().result.as_deref(), Some("Planted."));
    assert!(crew.topics().iter().all(|t| t == "task.changed"));
    assert!(board.update(one.id, &json!({ "after": [two.id] })).is_err(), "they would wait for each other");
}

#[tokio::test]
async fn a_busy_bot_starts_later_and_the_persons_own_tasks_stay_theirs() {
    let (crew, _, board) = setup();
    crew.busy_bots.lock().unwrap().insert("scout".into());
    let t = board.add(&json!({ "title": "Later", "bot_id": "scout" }), "person", 0).unwrap();
    let mine = board.add(&json!({ "title": "Call the shop" }), "person", 0).unwrap();
    assert_eq!((t.state, mine.status), (State::Ready, Status::Todo));
    assert_eq!(board.update(mine.id, &json!({ "status": "doing" })).unwrap().status, Status::Doing);
    assert_eq!(board.update(mine.id, &json!({ "status": "done" })).unwrap().status, Status::Done);
    crew.busy_bots.lock().unwrap().clear();
    board.tick();
    until("done", || board.get(t.id).unwrap().state == State::Done).await;
    assert_eq!(crew.seen.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn a_question_waits_for_the_answer_in_the_tasks_chat() {
    let (crew, _, board) = setup();
    *crew.pace_ms.lock().unwrap() = 40;
    let t = board.add(&json!({ "title": "Paint", "bot_id": "scout" }), "person", 0).unwrap();
    until("at work", || !crew.turns_of("scout").is_empty()).await;
    let here = ctx("scout", crew.turns_of("scout")[0].thread_id);
    assert_eq!(board.tools(&here).await.len(), 3);
    assert!(board.call(&here, "task_update", &json!({ "state": "ask", "text": "Which colour?" })).await.ok);
    until("asking", || board.get(t.id).unwrap().state == State::Asking).await;
    let q = crew.told.lock().unwrap().last().unwrap().clone();
    assert_eq!((q.kind, q.body.as_str()), (NewsKind::Question, "Which colour?"));
    // The person answers in that chat: chat runs the turn, and its end settles the task.
    board.turn_finished(here.thread_id.unwrap(), Uuid::new_v4(), true, "half");
    assert_eq!(board.get(t.id).unwrap().state, State::Asking);
    board.turn_finished(here.thread_id.unwrap(), Uuid::new_v4(), false, "Painted it green.");
    assert_eq!(board.get(t.id).unwrap().result.as_deref(), Some("Painted it green."));
}

#[tokio::test]
async fn three_turns_without_an_answer_fail_a_task_and_pause_stops_one() {
    let (crew, _, board) = setup();
    crew.will("scout", vec![say(""), Act::Fail("no key".into()), say(" ")]);
    let t = board.add(&json!({ "title": "Hard", "bot_id": "scout" }), "person", 0).unwrap();
    until("failed", || board.get(t.id).unwrap().state == State::Failed).await;
    assert_eq!(crew.turns_of("scout").len(), 3);
    assert_eq!(crew.told.lock().unwrap().last().unwrap().kind, NewsKind::NeedsFixing);
    crew.will("scout", vec![Act::Hang]);
    board.update(t.id, &json!({ "status": "todo" })).unwrap();
    until("at work again", || crew.turns_of("scout").len() == 4).await;
    assert!(board.update(t.id, &json!({ "bot_id": "kiwi" })).is_err());
    board.update(t.id, &json!({ "state": "paused" })).unwrap();
    until("free", || crew.working.lock().unwrap().is_empty()).await;
    assert_eq!(board.get(t.id).unwrap().state, State::Paused);
    board.delete(t.id).unwrap();
    assert!(board.list().is_empty());
}

#[tokio::test]
async fn work_cut_off_by_a_restart_is_tried_again() {
    let (crew, ledger, board) = setup();
    crew.will("scout", vec![Act::Hang]);
    let t = board.add(&json!({ "title": "Long", "bot_id": "scout" }), "person", 0).unwrap();
    until("at work", || crew.turns_of("scout").len() == 1).await;
    let after = TaskBoard::new(ledger, FakeCrew::new(&["Scout"]).links()).unwrap();
    let cut = after.get(t.id).unwrap();
    assert_eq!((cut.state, cut.tries), (State::Ready, 1));
    after.tick();
    until("done", || after.get(t.id).unwrap().state == State::Done).await;
}

#[tokio::test]
async fn bots_cannot_flood_the_board() {
    let (crew, _, board) = setup();
    crew.busy_bots.lock().unwrap().insert("kiwi".into());
    let me = ctx("scout", None);
    for n in 0..20 {
        assert!(board.call(&me, "task_add", &json!({ "title": format!("T{n}"), "bot": "Kiwi" })).await.ok);
    }
    assert!(!board.call(&me, "task_add", &json!({ "title": "One more", "bot": "Kiwi" })).await.ok);
    assert!(!board.call(&me, "task_update", &json!({ "state": "done", "text": "x" })).await.ok);
}
