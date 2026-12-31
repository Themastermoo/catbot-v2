//! Hand-offs from the ask to the report, with stand-in bots and chats.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use agent_team::SqliteAgentTeam;
use crew_port::stand_in::{Act, FakeCrew, say, until};
use crew_port::{ChatDeskPort, NewsKind};
use serde_json::{Value, json};
use sql_ledger::SqlLedger;
use team_port::{HandoffChange, HandoffRules, HandoffState, HandoffStorePort};
use team_runner::{Asker, TeamRunner};
use turn_port::{ToolContext, ToolProviderPort};
use uuid::Uuid;

struct Bench {
    crew: Arc<FakeCrew>,
    store: Arc<SqliteAgentTeam>,
    team: TeamRunner,
    /// Scout, in its chat with the person.
    scout: Asker,
}

fn bench(names: &[&str]) -> Bench {
    let crew = FakeCrew::new(names);
    let store = Arc::new(SqliteAgentTeam::new(Arc::new(Mutex::new(SqlLedger::open_in_memory().unwrap())), 2).unwrap());
    let team = TeamRunner::new(store.clone(), crew.links());
    let chat = crew.main_chat("scout").unwrap();
    let scout = Asker { bot_id: "scout".into(), thread_id: Some(chat), turn_id: Uuid::new_v4() };
    Bench { crew, store, team, scout }
}

impl Bench {
    fn state(&self, id: Uuid) -> HandoffState {
        self.store.get(id).unwrap().state
    }
    fn ctx(&self, bot: &str, turn_id: Uuid) -> ToolContext {
        ToolContext { bot_id: bot.into(), thread_id: self.scout.thread_id, turn_id, approval_mode: "default".into(), workspace_dir: "/tmp".into() }
    }
}

#[tokio::test]
async fn a_handoff_runs_in_its_own_chat_and_the_asker_goes_on_with_the_report() {
    let b = bench(&["Scout", "Kiwi"]);
    b.crew.will("kiwi", vec![say("The beds are dry.")]);
    let h = b.team.delegate(&b.scout, "Kiwi", "Check the beds", Value::Null, None).unwrap();
    until("the report", || !b.crew.turns_of("scout").is_empty()).await;

    let work = &b.crew.turns_of("kiwi")[0];
    assert_ne!(work.thread_id, b.scout.thread_id);
    assert!(work.text.contains("Check the beds"));
    let back = &b.crew.turns_of("scout")[0];
    assert_eq!(back.thread_id, b.scout.thread_id);
    assert!(back.text.contains("The beds are dry."));
    until("reported", || b.store.get(h.task_id).unwrap().reported).await;
    let done = b.store.get(h.task_id).unwrap();
    assert_eq!((done.state, done.thread_id), (HandoffState::Done, work.thread_id));
    // One line for the person, in the chat where it was asked.
    assert_eq!(*b.crew.notes.lock().unwrap(), vec![(b.scout.thread_id.unwrap(), "Scout asked Kiwi.".to_string())]);
    until("both events", || ["handoff.changed", "handoff.back"].iter().all(|t| b.crew.topics().contains(&t.to_string()))).await;
}

#[tokio::test]
async fn one_bot_works_on_two_at_once_and_the_rest_wait() {
    let b = bench(&["Scout", "Palette", "Kiwi"]);
    *b.crew.pace_ms.lock().unwrap() = 25;
    let palette_chat = b.crew.main_chat("palette").unwrap();
    let palette = Asker { bot_id: "palette".into(), thread_id: Some(palette_chat), turn_id: Uuid::new_v4() };
    let mut ids = Vec::new();
    for n in 0..5 {
        let asker = if n % 2 == 0 { &b.scout } else { &palette };
        ids.push(b.team.delegate(asker, "Kiwi", &format!("Job {n}"), Value::Null, None).unwrap().task_id);
    }
    assert_eq!(b.state(ids[1]), HandoffState::Running);
    assert_eq!(b.state(ids[2]), HandoffState::Queued);
    until("all done", || ids.iter().all(|i| b.state(*i) == HandoffState::Done)).await;
    assert_eq!(*b.crew.most_at_once.lock().unwrap(), 2);
    // Scout's three reports come back together as one message.
    until("the report", || !b.crew.turns_of("scout").is_empty()).await;
    tokio::time::sleep(Duration::from_millis(60)).await;
    assert_eq!(b.crew.turns_of("scout").len(), 1);
}

#[tokio::test]
async fn a_bot_in_the_middle_waits_for_its_own_handoff_before_it_reports() {
    let b = bench(&["Scout", "Kiwi", "Palette"]);
    *b.crew.pace_ms.lock().unwrap() = 40;
    b.crew.will("kiwi", vec![say("I asked Palette."), say("Plan with colours: green.")]);
    b.crew.will("palette", vec![say("Green.")]);
    let h = b.team.delegate(&b.scout, "Kiwi", "Plan the beds", Value::Null, None).unwrap();
    until("Kiwi at work", || !b.crew.turns_of("kiwi").is_empty()).await;
    let turn = b.crew.turns_of("kiwi")[0].turn_id;
    let kiwi = Asker { bot_id: "kiwi".into(), thread_id: b.crew.turns_of("kiwi")[0].thread_id, turn_id: turn };
    // Scout waits for Kiwi: work back to Scout would go in a circle.
    let circle = b.team.delegate(&kiwi, "Scout", "Do it yourself", Value::Null, None).unwrap_err();
    assert!(circle.contains("waits for your report"), "{circle}");
    b.team.delegate(&kiwi, "Palette", "Pick a colour", Value::Null, None).unwrap();

    until("the end", || b.state(h.task_id) == HandoffState::Done).await;
    assert_eq!(b.store.get(h.task_id).unwrap().report.as_deref(), Some("Plan with colours: green."));
    let second = &b.crew.turns_of("kiwi")[1];
    assert!(second.text.contains("Green.") && second.thread_id == kiwi.thread_id);
    until("back at Scout", || b.crew.turns_of("scout").len() == 1).await;
}

#[tokio::test]
async fn stop_ends_one_and_leaves_the_others() {
    let b = bench(&["Scout", "Kiwi", "Palette"]);
    b.crew.will("kiwi", vec![Act::Hang]);
    b.crew.will("palette", vec![Act::Hang]);
    let one = b.team.delegate(&b.scout, "Kiwi", "Long job", Value::Null, None).unwrap().task_id;
    let two = b.team.delegate(&b.scout, "Palette", "Other job", Value::Null, None).unwrap().task_id;
    until("both at work", || b.crew.seen.lock().unwrap().len() == 2).await;
    assert!(b.team.stop(one));
    assert!(!b.team.stop(one), "it has ended already");
    until("one free", || b.crew.working.lock().unwrap().len() == 1).await;
    assert_eq!((b.state(one), b.state(two)), (HandoffState::Stopped, HandoffState::Running));
    assert!(b.crew.turns_of("scout").is_empty(), "the other report is still to come");
    b.team.stop(two);
    until("Scout hears of both", || b.crew.turns_of("scout").len() == 1).await;
    assert!(b.crew.turns_of("scout")[0].text.contains("The person stopped it."));
}

#[tokio::test]
async fn words_for_a_handoff_go_into_its_turn_or_wait_for_the_next() {
    let b = bench(&["Scout", "Kiwi"]);
    *b.crew.pace_ms.lock().unwrap() = 40;
    let h = b.team.delegate(&b.scout, "Kiwi", "Paint", Value::Null, None).unwrap().task_id;
    until("at work", || !b.crew.turns_of("kiwi").is_empty()).await;
    assert_eq!(b.team.steer(h, "Use blue").await, Some(false));
    until("a second turn", || b.crew.turns_of("kiwi").len() == 2).await;
    assert!(b.crew.turns_of("kiwi")[1].text.contains("Use blue"));
    b.team.connect_steer(b.crew.clone());
    assert_eq!(b.team.steer(h, "Now red").await, Some(true));
    until("done", || b.state(h) == HandoffState::Done).await;
    assert_eq!(b.team.steer(h, "Too late").await, None);
}

#[tokio::test]
async fn chains_stop_at_the_depth_and_the_number() {
    let b = bench(&["Scout", "Kiwi", "Palette"]);
    b.store.set_rules(HandoffRules { depth: 1, replies: 2, ..HandoffRules::default() }).unwrap();
    b.crew.will("kiwi", vec![Act::Hang, Act::Hang]);
    b.team.delegate(&b.scout, "Kiwi", "One", Value::Null, None).unwrap();
    until("at work", || !b.crew.turns_of("kiwi").is_empty()).await;
    let deep = Asker { bot_id: "kiwi".into(), thread_id: None, turn_id: b.crew.turns_of("kiwi")[0].turn_id };
    assert!(b.team.delegate(&deep, "Palette", "Deeper", Value::Null, None).unwrap_err().contains("only 1 deep"));
    assert!(b.team.delegate(&b.scout, "Kiwi", "One", Value::Null, None).unwrap_err().contains("already on that"));
    b.team.delegate(&b.scout, "Kiwi", "Two", Value::Null, None).unwrap();
    assert!(b.team.delegate(&b.scout, "Palette", "Three", Value::Null, None).unwrap_err().contains("at most 2"));
    b.store.set_rules(HandoffRules { unlimited: true, ..HandoffRules::default() }).unwrap();
    b.team.delegate(&b.scout, "Palette", "Three", Value::Null, None).unwrap();
}

#[tokio::test]
async fn a_consult_answers_inside_the_turn_and_sends_no_second_report() {
    let b = bench(&["Scout", "Kiwi"]);
    b.crew.will("kiwi", vec![say("Paris.")]);
    let said = b.team.call(&b.ctx("scout", b.scout.turn_id), "consult", &json!({ "bot": "Kiwi", "question": "Capital of France?" })).await;
    assert!(said.ok && said.text.contains("Paris."), "{}", said.text);
    tokio::time::sleep(Duration::from_millis(40)).await;
    assert!(b.crew.turns_of("scout").is_empty());
    // Too slow: the turn goes on, and the answer comes as a message.
    b.team.set_consult_wait(Duration::from_millis(10));
    *b.crew.pace_ms.lock().unwrap() = 60;
    let said = b.team.call(&b.ctx("scout", b.scout.turn_id), "consult", &json!({ "bot": "Kiwi", "question": "Slow one?" })).await;
    assert!(said.text.contains("still works on it"), "{}", said.text);
    until("the late answer", || b.crew.turns_of("scout").len() == 1).await;
}

#[tokio::test]
async fn after_a_restart_cut_off_work_says_so_and_queued_work_goes_on() {
    let ledger = Arc::new(Mutex::new(SqlLedger::open_in_memory().unwrap()));
    let crew = FakeCrew::new(&["Scout", "Kiwi"]);
    let store = Arc::new(SqliteAgentTeam::new(ledger.clone(), 1).unwrap());
    let chat = crew.main_chat("scout").unwrap();
    // Before chat is ready, work stays in the queue.
    let early = TeamRunner::new(store.clone(), crew.links_without_turns());
    let asker = Asker { bot_id: "scout".into(), thread_id: Some(chat), turn_id: Uuid::new_v4() };
    let cut = early.delegate(&asker, "Kiwi", "Cut off", Value::Null, None).unwrap().task_id;
    let next = early.delegate(&asker, "Kiwi", "Queued", Value::Null, None).unwrap().task_id;
    assert!(crew.seen.lock().unwrap().is_empty());
    assert_eq!(store.claim(1)[0].task_id, cut);

    let store = Arc::new(SqliteAgentTeam::new(ledger, 1).unwrap());
    let team = TeamRunner::new(store.clone(), crew.links());
    team.recover();
    let row = store.get(cut).unwrap();
    assert_eq!(row.state, HandoffState::Failed);
    assert!(row.can_retry && row.error.unwrap().contains("closed while this ran"));
    assert_eq!(crew.told.lock().unwrap()[0].kind, NewsKind::NeedsFixing);
    team.pump();
    until("the queued one", || store.get(next).unwrap().state == HandoffState::Done).await;
    team.retry(cut).unwrap();
    until("the retry", || store.get(cut).unwrap().state == HandoffState::Done).await;
    assert!(team.retry(cut).is_err());
}

#[tokio::test]
async fn a_report_that_did_not_get_back_is_sent_after_a_restart() {
    let b = bench(&["Scout", "Kiwi"]);
    let idle = TeamRunner::new(b.store.clone(), b.crew.links_without_turns());
    let id = idle.delegate(&b.scout, "Kiwi", "Look", Value::Null, None).unwrap().task_id;
    b.store.claim(1);
    b.store.change(id, HandoffChange { state: Some(HandoffState::Done), turn_id: Some(None), report: Some("Seen.".into()), ..HandoffChange::default() });
    b.team.recover();
    b.team.pump();
    until("the report", || b.crew.turns_of("scout").iter().any(|t| t.text.contains("Seen."))).await;
}

#[tokio::test]
async fn a_question_to_the_person_shows_as_waiting() {
    let b = bench(&["Scout", "Kiwi"]);
    b.crew.will("kiwi", vec![Act::Hang]);
    let id = b.team.delegate(&b.scout, "Kiwi", "Ask first", Value::Null, None).unwrap().task_id;
    until("at work", || !b.crew.turns_of("kiwi").is_empty()).await;
    let ask = Uuid::new_v4();
    b.team.ask_opened(ask, b.crew.turns_of("kiwi")[0].turn_id);
    assert_eq!(b.state(id), HandoffState::WaitingForYes);
    b.team.ask_closed(ask);
    assert_eq!(b.state(id), HandoffState::Running);
    b.team.stop(id);
}

#[tokio::test]
async fn a_failure_reaches_the_asker_and_the_person() {
    let b = bench(&["Scout", "Kiwi"]);
    b.crew.will("kiwi", vec![Act::Fail("The AI is not signed in".into())]);
    let id = b.team.delegate(&b.scout, "Kiwi", "Try", Value::Null, None).unwrap().task_id;
    until("Scout hears", || !b.crew.turns_of("scout").is_empty()).await;
    assert!(b.crew.turns_of("scout")[0].text.contains("not signed in"));
    assert_eq!(b.state(id), HandoffState::Failed);
    assert!(b.crew.told.lock().unwrap().iter().any(|n| n.kind == NewsKind::NeedsFixing && n.body.contains("not signed in")));
}

#[tokio::test]
async fn the_report_tool_is_there_only_for_handed_work() {
    let b = bench(&["Scout", "Kiwi"]);
    *b.crew.pace_ms.lock().unwrap() = 40;
    let names = |defs: Vec<turn_port::ToolDef>| defs.into_iter().map(|d| d.name).collect::<Vec<_>>();
    assert_eq!(names(b.team.tools(&b.ctx("scout", b.scout.turn_id)).await), ["delegate", "consult", "handoffs"]);
    let id = b.team.delegate(&b.scout, "Kiwi", "Work", Value::Null, None).unwrap().task_id;
    until("at work", || !b.crew.turns_of("kiwi").is_empty()).await;
    let ctx = b.ctx("kiwi", b.crew.turns_of("kiwi")[0].turn_id);
    assert!(names(b.team.tools(&ctx).await).contains(&"report".to_string()));
    assert!(b.team.call(&ctx, "report", &json!({ "text": "Exact report" })).await.ok);
    until("done", || b.state(id) == HandoffState::Done).await;
    assert_eq!(b.store.get(id).unwrap().report.as_deref(), Some("Exact report"));
    let plan = ToolContext { approval_mode: "plan".into(), ..b.ctx("scout", b.scout.turn_id) };
    assert!(!b.team.call(&plan, "delegate", &json!({ "bot": "Kiwi", "goal": "x" })).await.ok);
}

#[tokio::test]
async fn closing_catbot_leaves_the_work_marked_as_cut_off() {
    let b = bench(&["Scout", "Kiwi"]);
    b.crew.will("kiwi", vec![Act::Hang]);
    let id = b.team.delegate(&b.scout, "Kiwi", "Long", Value::Null, None).unwrap().task_id;
    until("at work", || !b.crew.turns_of("kiwi").is_empty()).await;
    b.team.shut_down();
    until("the turn stopped", || b.crew.working.lock().unwrap().is_empty()).await;
    assert_eq!(b.state(id), HandoffState::Running);
    let next = TeamRunner::new(b.store.clone(), b.crew.links());
    next.recover();
    assert!(b.store.get(id).unwrap().error.unwrap().contains("closed while this ran"));
}

#[tokio::test]
async fn private_chat_between_two_bots_reuses_existing_thread() {
    let b = bench(&["Codemonkey", "Ockham", "Palette"]);
    let cm_chat = b.crew.main_chat("codemonkey").unwrap();
    let pal_chat = b.crew.main_chat("palette").unwrap();
    let cm1 = Asker { bot_id: "codemonkey".into(), thread_id: Some(cm_chat), turn_id: Uuid::new_v4() };
    let cm2 = Asker { bot_id: "codemonkey".into(), thread_id: Some(cm_chat), turn_id: Uuid::new_v4() };
    let cm3 = Asker { bot_id: "codemonkey".into(), thread_id: Some(cm_chat), turn_id: Uuid::new_v4() };
    let pal = Asker { bot_id: "palette".into(), thread_id: Some(pal_chat), turn_id: Uuid::new_v4() };

    b.crew.will("ockham", vec![say("First reply."), say("Second reply."), say("Palette reply."), say("Fresh reply.")]);

    let first = b.team.delegate(&cm1, "Ockham", "First ask", Value::Null, None).unwrap();
    until("first done", || b.state(first.task_id) == HandoffState::Done).await;
    let first_thread = b.store.get(first.task_id).unwrap().thread_id.unwrap();

    // Second private ask from Codemonkey to Ockham reuses the same private chat automatically.
    let second = b.team.delegate(&cm2, "Ockham", "Second ask", Value::Null, None).unwrap();
    until("second done", || b.state(second.task_id) == HandoffState::Done).await;
    let second_thread = b.store.get(second.task_id).unwrap().thread_id.unwrap();
    assert_eq!(second_thread, first_thread, "expected Codemonkey -> Ockham to reuse their existing private chat");

    // A different bot (Palette -> Ockham) still gets its own separate private chat.
    let other = b.team.delegate(&pal, "Ockham", "Palette ask", Value::Null, None).unwrap();
    until("palette done", || b.state(other.task_id) == HandoffState::Done).await;
    let pal_thread = b.store.get(other.task_id).unwrap().thread_id.unwrap();
    assert_ne!(pal_thread, first_thread);

    // If the user archives the Codemonkey <-> Ockham chat, the next ask opens a fresh one.
    b.crew.archive(first_thread);
    let third = b.team.delegate(&cm3, "Ockham", "After archive", Value::Null, None).unwrap();
    until("third done", || b.state(third.task_id) == HandoffState::Done).await;
    let third_thread = b.store.get(third.task_id).unwrap().thread_id.unwrap();
    assert_ne!(third_thread, first_thread);
}
