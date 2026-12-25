use std::sync::{Arc, Mutex};

use chrono::{DateTime, Duration, Utc};
use crew_port::stand_in::{FakeCrew, until};
use crew_port::{ChannelSayPort, NewsKind};
use job_runs::JobRuns;
use schedules::{MessageState, Schedules};
use serde_json::{Value, json};
use sql_ledger::SqlLedger;
use turn_port::{ToolContext, ToolProviderPort, TurnOrigin};
use uuid::Uuid;

#[derive(Default)]
struct Door(Mutex<Vec<(String, String)>>);
impl ChannelSayPort for Door {
    fn say(&self, channel: &str, text: &str) -> Result<(), String> {
        self.0.lock().unwrap().push((channel.into(), text.into()));
        Ok(())
    }
}

fn setup() -> (Arc<FakeCrew>, Arc<Mutex<SqlLedger>>, Schedules, Arc<Door>) {
    let crew = FakeCrew::new(&["Scout", "Kiwi"]);
    let ledger = Arc::new(Mutex::new(SqlLedger::open_in_memory().unwrap()));
    let door = Arc::new(Door::default());
    let jobs = Arc::new(JobRuns::new(ledger.clone(), crew.links()).unwrap());
    let schedules = Schedules::new(ledger.clone(), crew.links(), jobs, Some(door.clone())).unwrap();
    (crew, ledger, schedules, door)
}

fn body(when: Value) -> Value {
    json!({ "name": "Water", "bot_id": "scout", "prompt": "Water the beds", "when": when, "time_zone": "America/Chicago" })
}

fn at(text: &str) -> DateTime<Utc> {
    text.parse().unwrap()
}

#[tokio::test]
async fn a_schedule_runs_at_its_time_in_its_own_chat() {
    let (crew, _, schedules, _) = setup();
    let s = schedules.create(&body(json!({ "kind": "daily", "time": "09:00" })), "person", at("2026-12-24T12:00:00Z")).unwrap();
    assert_eq!(s.next_at.as_deref(), Some("2026-12-24T15:00:00.000Z"));
    schedules.tick(at("2026-12-24T14:59:59Z"));
    assert!(schedules.runs(s.id).is_empty());
    schedules.tick(at("2026-12-24T15:00:05Z"));
    schedules.tick(at("2026-12-24T15:00:10Z"));
    until("a run", || !crew.turns_of("scout").is_empty()).await;
    let turn = &crew.turns_of("scout")[0];
    assert_eq!(turn.origin, TurnOrigin::Schedule { job_id: s.id });
    assert!(turn.text.contains("Water the beds"));
    assert_eq!(schedules.runs(s.id).len(), 1);
    assert_eq!(schedules.shown(&s)["thread_id"], json!(turn.thread_id));
    assert_eq!(schedules.get(s.id).unwrap().next_at.as_deref(), Some("2026-12-25T15:00:00.000Z"));
}

#[tokio::test]
async fn times_missed_in_sleep_are_one_run_and_once_ends_after_it() {
    let (crew, _, schedules, _) = setup();
    let start = at("2026-12-24T12:00:00Z");
    let every = schedules.create(&body(json!({ "kind": "every", "minutes": 10 })), "person", start).unwrap();
    let once = schedules.create(&body(json!({ "kind": "once", "at": "2026-12-24T07:00" })), "person", start).unwrap();
    schedules.tick(start + Duration::hours(9) + Duration::seconds(5));
    until("both ran", || crew.turns_of("scout").len() == 2).await;
    assert_eq!(schedules.runs(every.id).len(), 1);
    assert_eq!(schedules.get(every.id).unwrap().next_at.as_deref(), Some("2026-12-24T21:10:00.000Z"));
    let once = schedules.get(once.id).unwrap();
    assert!(!once.enabled && once.next_at.is_none());
    let past = schedules.update(once.id, &json!({ "enabled": true }), start + Duration::hours(9)).unwrap_err();
    assert!(past.contains("passed"));
}

#[tokio::test]
async fn nothing_is_taken_before_chat_is_ready_and_a_missing_bot_is_said() {
    let (crew, ledger, schedules, _) = setup();
    let start = at("2026-12-24T12:00:00Z");
    let s = schedules.create(&body(json!({ "kind": "every", "minutes": 10 })), "person", start).unwrap();
    let links = crew.links_without_turns();
    let early = Schedules::new(ledger.clone(), links.clone(), Arc::new(JobRuns::new(ledger, links).unwrap()), None).unwrap();
    early.tick(start + Duration::hours(1));
    assert_eq!(early.get(s.id).unwrap().next_at, s.next_at);
    crew.cards.lock().unwrap().clear();
    schedules.tick(start + Duration::hours(1));
    assert!(schedules.get(s.id).unwrap().problem.unwrap().contains("bot is gone"));
    assert_eq!(crew.told.lock().unwrap()[0].kind, NewsKind::NeedsFixing);
}

#[tokio::test]
async fn a_message_for_later_goes_to_its_chat_once_and_says_when_it_is_late() {
    let (crew, ledger, schedules, door) = setup();
    let now = Utc::now();
    let soon = (now + Duration::minutes(5)).to_rfc3339();
    let m = schedules.schedule_message(&json!({ "bot_id": "scout", "text": "Good morning", "at": soon }), now).unwrap();
    schedules.schedule_message(&json!({ "channel_id": "garden", "text": "Hello all", "at": (now + Duration::minutes(5)).timestamp_millis() }), now).unwrap();
    schedules.tick(now + Duration::minutes(4));
    assert_eq!(schedules.messages()[0].state, MessageState::Waiting);
    schedules.tick(now + Duration::minutes(5));
    schedules.tick(now + Duration::minutes(5));
    until("sent", || schedules.messages().iter().all(|m| m.state == MessageState::Sent)).await;
    assert_eq!(crew.turns_of("scout").iter().map(|t| (t.text.as_str(), t.origin.clone())).collect::<Vec<_>>(), [("Good morning", TurnOrigin::Person)]);
    assert_eq!(*door.0.lock().unwrap(), [("garden".to_string(), "Hello all".to_string())]);
    assert!(crew.notes.lock().unwrap().is_empty());
    assert!(!schedules.messages().iter().any(|x| x.late));

    let late = schedules.schedule_message(&json!({ "bot_id": "scout", "text": "Late one", "at": soon }), now).unwrap();
    schedules.tick(now + Duration::hours(3));
    until("the late one", || schedules.messages().iter().any(|x| x.id == late.id && x.state == MessageState::Sent)).await;
    assert!(crew.notes.lock().unwrap()[0].1.contains("late"));

    // Cut off on its way out: not sent twice.
    ledger.lock().unwrap().connection().execute("UPDATE schedules_messages SET state = 'sending' WHERE id = ?1", [m.id.to_string()]).unwrap();
    let jobs = Arc::new(JobRuns::new(ledger.clone(), crew.links()).unwrap());
    let after = Schedules::new(ledger, crew.links(), jobs, None).unwrap();
    let cut = after.messages().into_iter().find(|x| x.id == m.id).unwrap();
    assert!(cut.state == MessageState::Failed && cut.error.unwrap().contains("Look in the chat"));

    assert!(schedules.schedule_message(&json!({ "bot_id": "scout", "text": "x", "at": "2020-01-01T00:00" }), now).is_err());
    assert!(schedules.schedule_message(&json!({ "bot_id": "nobody", "text": "x", "at": soon }), now).is_err());
}

#[tokio::test]
async fn a_bot_keeps_to_its_own_schedules_and_cannot_start_itself() {
    let (crew, _, schedules, _) = setup();
    let chat = Uuid::new_v4();
    let ctx = |bot: &str, thread| ToolContext { bot_id: bot.into(), thread_id: Some(thread), turn_id: Uuid::new_v4(), approval_mode: "default".into(), workspace_dir: "/tmp".into() };
    let made = schedules
        .call(&ctx("scout", chat), "schedule", &json!({ "action": "create", "name": "Beds", "instructions": "Look", "when": { "kind": "daily", "time": "09:00" } }))
        .await;
    assert!(made.ok, "{}", made.text);
    let s = schedules.list().pop().unwrap();
    assert_eq!((s.bot_id.as_str(), s.created_by.as_str()), ("scout", "scout"));
    assert_eq!(crew.notes.lock().unwrap()[0], (chat, "Scout set up a schedule: Beds.".to_string()));
    let id = json!(s.id);
    assert!(!schedules.call(&ctx("kiwi", chat), "schedule", &json!({ "action": "delete", "id": id })).await.ok);
    assert!(schedules.call(&ctx("scout", chat), "schedule", &json!({ "action": "run_now", "id": id })).await.ok);
    let own: Uuid = serde_json::from_value(schedules.shown(&s)["thread_id"].clone()).unwrap();
    assert!(schedules.call(&ctx("scout", own), "schedule", &json!({ "action": "run_now", "id": id })).await.text.contains("cannot start itself"));
    assert!(schedules.call(&ctx("scout", chat), "schedule", &json!({ "action": "delete", "id": id })).await.ok);
    assert!(schedules.list().is_empty());
}

#[tokio::test]
async fn an_old_job_keeps_its_time() {
    let (_, _, schedules, _) = setup();
    let id = Uuid::new_v4();
    schedules.import(id, "Old", "scout", "Do it", at("2026-12-25T00:00:00Z"), Some(3600), true).unwrap();
    let s = schedules.get(id).unwrap();
    assert_eq!(s.next_at.as_deref(), Some("2026-12-25T00:00:00.000Z"));
    schedules.tick(at("2026-12-25T00:00:01Z"));
    assert_eq!(schedules.get(id).unwrap().next_at.as_deref(), Some("2026-12-25T01:00:00.000Z"));
}
