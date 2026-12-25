use std::sync::{Arc, Mutex};

use burst::{BurstState, Bursts, PartState};
use crew_port::stand_in::{Act, FakeCrew, say, until};
use crew_port::{ChatDeskPort, NewsKind};
use serde_json::json;
use sql_ledger::SqlLedger;
use turn_port::{ToolContext, ToolProviderPort, TurnOrigin};
use uuid::Uuid;

fn setup() -> (Arc<FakeCrew>, Arc<Mutex<SqlLedger>>, Bursts, Uuid) {
    let crew = FakeCrew::new(&["Scout"]);
    let ledger = Arc::new(Mutex::new(SqlLedger::open_in_memory().unwrap()));
    let bursts = Bursts::new(ledger.clone(), crew.links()).unwrap();
    let chat = crew.main_chat("scout").unwrap();
    (crew, ledger, bursts, chat)
}

fn job(parts: usize) -> serde_json::Value {
    json!({ "task": "Check the pages", "instructions": "Be brief.", "items": (0..parts).map(|n| format!("page {n}")).collect::<Vec<_>>() })
}

#[tokio::test]
async fn parts_run_three_at_once_and_one_result_comes_back() {
    let (crew, _, bursts, chat) = setup();
    *crew.pace_ms.lock().unwrap() = 20;
    crew.will("scout", (0..5).map(|n| say(&format!("result {n}"))).collect());
    let b = bursts.propose("scout", chat, &job(5)).unwrap();
    until("finished", || bursts.get(b.id).unwrap().state == BurstState::Finished).await;
    assert_eq!(*crew.most_at_once.lock().unwrap(), 3);
    let turns = crew.turns_of("scout");
    assert_eq!(turns.len(), 6);
    let merge = turns.last().unwrap();
    assert_eq!((merge.thread_id, merge.origin.clone()), (Some(chat), TurnOrigin::Burst { parent_thread: chat }));
    assert!((0..5).all(|n| merge.text.contains(&format!("result {n}"))));
    until("archived", || crew.archived.lock().unwrap().len() == 5).await;
}

#[tokio::test]
async fn a_big_one_waits_for_the_person_who_can_change_it() {
    let (crew, _, bursts, chat) = setup();
    let b = bursts.propose("scout", chat, &job(6)).unwrap();
    assert_eq!(b.state, BurstState::Proposed);
    assert_eq!(crew.told.lock().unwrap()[0].kind, NewsKind::Question);
    assert!(crew.turns_of("scout").is_empty());
    bursts.run(b.id, Some(&json!(["only", "two"]))).unwrap();
    assert!(crew.settled.lock().unwrap().contains(&format!("burst:{}", b.id)));
    until("finished", || bursts.get(b.id).unwrap().state == BurstState::Finished).await;
    assert_eq!(crew.turns_of("scout").len(), 3);
    assert!(bursts.run(b.id, None).is_err());
    assert!(bursts.propose("scout", chat, &job(26)).is_err() && bursts.propose("scout", chat, &job(1)).is_err());
}

#[tokio::test]
async fn failed_parts_are_named_and_run_again_alone() {
    let (crew, _, bursts, chat) = setup();
    crew.will("scout", vec![say("fine"), Act::Fail("no key".into())]);
    let b = bursts.propose("scout", chat, &job(2)).unwrap();
    until("finished", || bursts.get(b.id).unwrap().state == BurstState::Finished).await;
    assert!(crew.turns_of("scout").last().unwrap().text.contains("no key"));
    assert!(bursts.get(b.id).unwrap().note.unwrap().contains("1 of the parts failed"));
    bursts.retry(b.id).unwrap();
    until("again", || bursts.get(b.id).unwrap().note.is_none() && bursts.get(b.id).unwrap().state == BurstState::Finished).await;
    assert_eq!(crew.turns_of("scout").len(), 5, "two parts, a merge, one part again, a merge");
}

#[tokio::test]
async fn cancel_stops_the_parts_and_a_restart_is_said() {
    let (crew, ledger, bursts, chat) = setup();
    crew.will("scout", vec![Act::Hang; 6]);
    let b = bursts.propose("scout", chat, &job(4)).unwrap();
    until("three at work", || crew.turns_of("scout").len() == 3).await;
    bursts.cancel(b.id).unwrap();
    until("free", || crew.working.lock().unwrap().is_empty()).await;
    assert!(bursts.get(b.id).unwrap().parts.iter().all(|p| p.state == PartState::Cancelled));
    assert_eq!(crew.turns_of("scout").len(), 3, "no merge");

    let b = bursts.propose("scout", chat, &job(2)).unwrap();
    until("at work", || crew.turns_of("scout").len() == 5).await;
    let after = Bursts::new(ledger, crew.links()).unwrap();
    let cut = after.get(b.id).unwrap();
    assert!(cut.state == BurstState::Interrupted && cut.parts[0].state == PartState::Failed);
    bursts.shut_down();
}

#[tokio::test]
async fn a_part_cannot_burst_again() {
    let (crew, _, bursts, chat) = setup();
    let ctx = |thread| ToolContext { bot_id: "scout".into(), thread_id: Some(thread), turn_id: Uuid::new_v4(), approval_mode: "default".into(), workspace_dir: "/tmp".into() };
    assert!(bursts.call(&ctx(chat), "burst", &job(2)).await.ok);
    until("parts", || !crew.turns_of("scout").is_empty()).await;
    let part = crew.turns_of("scout")[0].thread_id.unwrap();
    assert!(bursts.tools(&ctx(part)).await.is_empty());
    assert!(!bursts.call(&ctx(part), "burst", &job(2)).await.ok);
}
