use std::sync::{Arc, Mutex};

use crew_port::stand_in::{Act, FakeCrew, say, until};
use crew_port::{JobRunPort, JobStart, JobState, NewsKind};
use job_runs::JobRuns;
use sql_ledger::SqlLedger;
use turn_port::TurnOrigin;
use uuid::Uuid;

fn job(id: Uuid) -> JobStart {
    JobStart {
        job_id: id,
        kind: "schedule".into(),
        name: "Water".into(),
        bot_id: "scout".into(),
        text: "Water the beds".into(),
        source: "manual".into(),
        scheduled_for: None,
        origin: TurnOrigin::Schedule { job_id: id },
        thread_id: None,
    }
}

fn ledger() -> Arc<Mutex<SqlLedger>> {
    Arc::new(Mutex::new(SqlLedger::open_in_memory().unwrap()))
}

#[tokio::test]
async fn runs_share_the_jobs_chat_and_a_third_is_skipped() {
    let crew = FakeCrew::new(&["Scout"]);
    let runs = JobRuns::new(ledger(), crew.links()).unwrap();
    let id = Uuid::new_v4();
    crew.will("scout", vec![Act::Hang, say("Watered.")]);
    assert_eq!(runs.start(job(id)).unwrap().state, JobState::Working);
    assert_eq!(runs.start(job(id)).unwrap().state, JobState::Waiting);
    assert_eq!(runs.start(job(id)).unwrap().state, JobState::Skipped);
    until("the first at work", || crew.turns_of("scout").len() == 1).await;
    assert!(runs.active(id));
    assert!(runs.stop(id), "both stop");
    until("both ended", || !runs.active(id)).await;
    assert_eq!(crew.turns_of("scout").len(), 1);

    runs.start(job(id)).unwrap();
    until("done", || runs.runs(id, 10)[0].state == JobState::Done).await;
    let seen = crew.turns_of("scout");
    assert_eq!(seen[0].thread_id, seen[1].thread_id);
    assert!(runs.owns_chat("schedule", seen[0].thread_id.unwrap()) && !runs.owns_chat("trigger", seen[0].thread_id.unwrap()));
    assert_eq!(crew.told.lock().unwrap().last().unwrap().body, "Watered.");
}

#[tokio::test]
async fn a_failure_and_a_missing_bot_are_said() {
    let crew = FakeCrew::new(&["Scout"]);
    let runs = JobRuns::new(ledger(), crew.links()).unwrap();
    let id = Uuid::new_v4();
    crew.will("scout", vec![Act::Fail("no key".into())]);
    runs.start(job(id)).unwrap();
    until("failed", || runs.runs(id, 1)[0].state == JobState::Failed).await;
    until("told", || crew.told.lock().unwrap().iter().any(|n| n.kind == NewsKind::NeedsFixing && n.body == "no key")).await;
    assert!(runs.start(JobStart { bot_id: "gone".into(), ..job(id) }).unwrap_err().contains("gone"));
    crew.cards.lock().unwrap()[0].archived = true;
    assert!(runs.start(job(id)).unwrap_err().contains("archived"));
}

#[tokio::test]
async fn a_run_cut_off_by_a_restart_is_marked() {
    let ledger = ledger();
    let crew = FakeCrew::new(&["Scout"]);
    let runs = JobRuns::new(ledger.clone(), crew.links()).unwrap();
    let id = Uuid::new_v4();
    crew.will("scout", vec![Act::Hang]);
    runs.start(job(id)).unwrap();
    let after = JobRuns::new(ledger, crew.links()).unwrap();
    let run = &after.runs(id, 1)[0];
    assert_eq!(run.state, JobState::Failed);
    assert!(run.error.as_ref().unwrap().contains("closed while this ran"));
}
