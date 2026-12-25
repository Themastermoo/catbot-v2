use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use chief::{BotSettings, Chief, TeamAdminPort};
use chrono::{DateTime, Duration, Utc};
use crew_port::stand_in::{FakeCrew, until};
use crew_port::{BotCard, JobRun, JobRunPort, JobStart, JobState, TeamCard};
use serde_json::{Value, json};
use sql_ledger::SqlLedger;
use turn_port::{ApprovalAnswer, ApprovalAsk, ApprovalAskPort, ToolContext, ToolOutput, ToolProviderPort};
use uuid::Uuid;

/// Keeps the bots' settings, and shows them to the crew.
struct Office {
    bots: Mutex<HashMap<String, BotSettings>>,
    crew: Arc<FakeCrew>,
}

impl TeamAdminPort for Office {
    fn settings(&self, id: &str) -> Option<BotSettings> {
        self.bots.lock().unwrap().get(id).cloned()
    }
    fn create(&self, s: &BotSettings) -> Result<String, String> {
        let id = s.name.to_lowercase();
        self.crew.cards.lock().unwrap().push(BotCard { id: id.clone(), name: s.name.clone(), ..BotCard::default() });
        self.save(&id, s)?;
        Ok(id)
    }
    fn save(&self, id: &str, s: &BotSettings) -> Result<(), String> {
        self.bots.lock().unwrap().insert(id.into(), s.clone());
        Ok(())
    }
    fn knows_engine(&self, id: &str) -> bool {
        id == "ollama" || id == "claude"
    }
    fn default_engine(&self) -> String {
        "ollama".into()
    }
}

/// Answers as told, and keeps the questions.
struct Person {
    says: Mutex<ApprovalAnswer>,
    asked: Mutex<Vec<ApprovalAsk>>,
    /// Happens while the question is open.
    meanwhile: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

#[async_trait]
impl ApprovalAskPort for Person {
    async fn ask(&self, ask: ApprovalAsk) -> ApprovalAnswer {
        self.asked.lock().unwrap().push(ask);
        if let Some(f) = self.meanwhile.lock().unwrap().take() {
            f();
        }
        self.says.lock().unwrap().clone()
    }
}

#[derive(Default)]
struct Jobs(Mutex<Vec<JobStart>>);
impl JobRunPort for Jobs {
    fn start(&self, job: JobStart) -> Result<JobRun, String> {
        let run = JobRun {
            run_id: Uuid::new_v4(),
            job_id: job.job_id,
            state: JobState::Working,
            source: String::new(),
            scheduled_for: None,
            started_at: String::new(),
            finished_at: None,
            thread_id: job.thread_id,
            output: None,
            error: None,
        };
        self.0.lock().unwrap().push(job);
        Ok(run)
    }
    fn runs(&self, _: Uuid, _: usize) -> Vec<JobRun> {
        Vec::new()
    }
    fn stop(&self, _: Uuid) -> bool {
        false
    }
    fn owns_chat(&self, _: &str, _: Uuid) -> bool {
        false
    }
    fn chat_of(&self, _: Uuid) -> Option<Uuid> {
        None
    }
    fn active(&self, _: Uuid) -> bool {
        false
    }
    fn forget(&self, _: Uuid) {}
}

struct Bench {
    crew: Arc<FakeCrew>,
    office: Arc<Office>,
    person: Arc<Person>,
    jobs: Arc<Jobs>,
    chief: Chief,
}

fn yes() -> ApprovalAnswer {
    ApprovalAnswer::Choice { text: "Do it".into() }
}

fn bench() -> Bench {
    let crew = FakeCrew::new(&["Moxie", "Scout", "Kiwi"]);
    crew.cards.lock().unwrap()[0].is_chief = true;
    let set = |name: &str, mode: &str| BotSettings {
        name: name.into(),
        title: String::new(),
        instructions: "Help".into(),
        engine_id: "ollama".into(),
        model: None,
        approval_mode: mode.into(),
        team_id: None,
        archived: false,
    };
    let bots = HashMap::from([
        ("moxie".to_string(), set("Moxie", "default")),
        ("scout".to_string(), set("Scout", "acceptEdits")),
        ("kiwi".to_string(), set("Kiwi", "default")),
    ]);
    let office = Arc::new(Office { bots: Mutex::new(bots), crew: crew.clone() });
    let person = Arc::new(Person { says: Mutex::new(yes()), asked: Mutex::default(), meanwhile: Mutex::default() });
    let jobs = Arc::new(Jobs::default());
    let ledger = Arc::new(Mutex::new(SqlLedger::open_in_memory().unwrap()));
    let chief = Chief::new(ledger, crew.links(), jobs.clone(), office.clone()).unwrap();
    chief.connect_asks(person.clone());
    Bench { crew, office, person, jobs, chief }
}

impl Bench {
    async fn propose(&self, change: Value) -> ToolOutput {
        self.propose_as("moxie", change).await
    }
    async fn propose_as(&self, bot: &str, change: Value) -> ToolOutput {
        let ctx = ToolContext { bot_id: bot.into(), thread_id: None, turn_id: Uuid::new_v4(), approval_mode: "bypassPermissions".into(), workspace_dir: "/tmp".into() };
        self.chief.call(&ctx, "propose_team_change", &change).await
    }
    fn scout(&self) -> BotSettings {
        self.office.settings("scout").unwrap()
    }
}

#[tokio::test]
async fn a_change_happens_only_after_a_yes_and_can_be_undone() {
    let b = bench();
    let change = json!({ "action": "change_bot", "bot": "Scout", "instructions": "Watch the beds", "ai": "claude" });
    for no in [
        ApprovalAnswer::Choice { text: "Leave it".into() },
        ApprovalAnswer::Choice { text: "do it later".into() },
        ApprovalAnswer::Deny { reason: None },
        // A standing rule is not a yes to this.
        ApprovalAnswer::Always,
        ApprovalAnswer::AllowTurn,
    ] {
        *b.person.says.lock().unwrap() = no;
        assert!(!b.propose(change.clone()).await.ok);
        assert_eq!(b.scout().instructions, "Help");
    }
    *b.person.says.lock().unwrap() = yes();
    let done = b.propose(change).await;
    assert!(done.ok, "{}", done.text);
    let asked = b.person.asked.lock().unwrap().last().unwrap().clone();
    assert!(asked.summary == "Change Scout" && asked.detail.contains("Watch the beds") && asked.choices.len() == 2);
    assert_eq!((b.scout().instructions.as_str(), b.scout().engine_id.as_str()), ("Watch the beds", "claude"));

    let kept = b.chief.changes();
    b.chief.undo(kept[0].id).unwrap();
    assert_eq!((b.scout().instructions.as_str(), b.scout().engine_id.as_str()), ("Help", "ollama"));
    assert!(b.chief.undo(kept[0].id).is_err());
}

#[tokio::test]
async fn approval_levels_only_go_down_and_never_its_own() {
    let b = bench();
    for refused in [
        json!({ "action": "change_bot", "bot": "Scout", "approval": "bypassPermissions" }),
        json!({ "action": "change_bot", "bot": "Kiwi", "approval": "acceptEdits" }),
        json!({ "action": "change_bot", "bot": "Kiwi", "approval": "auto" }),
        json!({ "action": "change_bot", "bot": "Moxie", "approval": "plan" }),
        json!({ "action": "create_bot", "name": "New", "approval": "acceptEdits" }),
        json!({ "action": "archive_bot", "bot": "Moxie" }),
    ] {
        assert!(!b.propose(refused.clone()).await.ok, "{refused}");
    }
    assert!(b.person.asked.lock().unwrap().is_empty(), "the person is not even asked");
    assert!(b.propose(json!({ "action": "change_bot", "bot": "Scout", "approval": "default" })).await.ok);

    // It was lowered while the question was open: what was shown is not what would happen.
    let office = b.office.clone();
    *b.person.meanwhile.lock().unwrap() = Some(Box::new(move || {
        let lower = BotSettings { approval_mode: "plan".into(), ..office.settings("scout").unwrap() };
        office.save("scout", &lower).unwrap();
    }));
    assert!(!b.propose(json!({ "action": "change_bot", "bot": "Scout", "title": "Gardener" })).await.ok);
    assert_eq!(b.scout().approval_mode, "plan");
}

#[tokio::test]
async fn only_the_chief_can_and_only_with_somebody_to_ask() {
    let b = bench();
    assert!(!b.propose_as("scout", json!({ "action": "archive_bot", "bot": "Kiwi" })).await.ok);
    b.chief.connect_asks(Arc::new(turn_port::DenyAll));
    assert!(!b.propose(json!({ "action": "archive_bot", "bot": "Kiwi" })).await.ok);
    assert!(!b.office.settings("kiwi").unwrap().archived);
}

#[tokio::test]
async fn it_makes_moves_and_archives_bots() {
    let b = bench();
    *b.crew.team_cards.lock().unwrap() = vec![TeamCard { id: "t1".into(), name: "Garden".into(), ..TeamCard::default() }];
    assert!(b.propose(json!({ "action": "create_bot", "name": "Palette", "instructions": "Paint" })).await.ok);
    assert_eq!(b.office.settings("palette").unwrap().approval_mode, "default");
    assert!(!b.propose(json!({ "action": "create_bot", "name": "palette" })).await.ok, "the name is taken");
    assert!(b.propose(json!({ "action": "move_bot", "bot": "Scout", "team": "garden" })).await.ok);
    assert_eq!(b.scout().team_id.as_deref(), Some("t1"));
    assert!(b.propose(json!({ "action": "archive_bot", "bot": "Kiwi" })).await.ok);
    assert!(b.office.settings("kiwi").unwrap().archived);
    // Undo of a new bot puts it away. Its chats stay.
    let made = b.chief.changes().into_iter().find(|c| c.before.is_none()).unwrap();
    b.chief.undo(made.id).unwrap();
    assert!(b.office.settings("palette").unwrap().archived);
}

fn at(text: &str) -> DateTime<Utc> {
    text.parse().unwrap()
}

#[tokio::test]
async fn the_brief_comes_once_a_day_in_the_persons_zone() {
    let b = bench();
    b.chief.set_settings(&json!({ "watch": false, "time_zone": "America/Chicago", "brief": { "time": "08:00" } })).unwrap();
    b.chief.tick(at("2026-12-23T18:00:00Z"));
    b.chief.turn_finished("scout", None, true, "Beds watered");
    b.chief.turn_finished("kiwi", None, false, "No key");
    b.chief.tick(at("2026-12-23T19:00:00Z"));
    assert!(b.jobs.0.lock().unwrap().is_empty(), "a new Catbot has nothing to tell on its first day");
    b.chief.tick(at("2026-12-24T13:59:00Z"));
    assert!(b.jobs.0.lock().unwrap().is_empty());
    b.chief.tick(at("2026-12-24T18:00:00Z"));
    b.chief.tick(at("2026-12-24T19:00:00Z"));
    // Saturday is not one of its days.
    b.chief.tick(at("2026-12-26T18:00:00Z"));
    {
        let jobs = b.jobs.0.lock().unwrap();
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].bot_id, "moxie");
        assert!(jobs[0].text.contains("Thursday, December 24"), "{}", jobs[0].text);
    }
    let now = Utc::now();
    b.chief.brief(now).unwrap();
    assert!(b.chief.set_settings(&json!({ "brief": { "time": "8 am" } })).is_err());
    assert!(b.chief.set_settings(&json!({ "time_zone": "Mars" })).is_err());
    assert_eq!(b.chief.settings().brief.time, "08:00");
}

#[tokio::test]
async fn the_brief_holds_what_the_bots_did() {
    let b = bench();
    b.chief.turn_finished("scout", None, true, "Beds watered");
    b.chief.turn_finished("kiwi", None, false, "No key");
    b.chief.brief(Utc::now()).unwrap();
    let text = b.jobs.0.lock().unwrap()[0].text.clone();
    assert!(text.contains("Scout: 1 answers") && text.contains("Beds watered") && text.contains("Kiwi: No key"), "{text}");
}

#[tokio::test]
async fn the_watch_tells_of_new_trouble_once_and_not_of_its_own() {
    let b = bench();
    let start = Utc::now();
    b.chief.set_settings(&json!({ "brief": { "on": false } })).unwrap();
    b.chief.turn_finished("scout", None, false, "Old trouble");
    b.chief.tick(start);
    assert!(b.jobs.0.lock().unwrap().is_empty(), "trouble from before is not news");
    b.chief.turn_finished("scout", None, false, "The key is wrong");
    b.chief.turn_finished("moxie", None, false, "My own trouble");
    let ask = ApprovalAsk {
        ask_id: Uuid::new_v4(),
        turn_id: Uuid::new_v4(),
        thread_id: None,
        bot_id: "kiwi".into(),
        action_kind: "shell.run".into(),
        summary: "Run make".into(),
        detail: String::new(),
        choices: vec![],
    };
    b.chief.ask_opened(&ask, start);
    b.chief.tick(start + Duration::minutes(10));
    assert!(b.jobs.0.lock().unwrap().is_empty(), "it looks every half hour");
    b.chief.tick(start + Duration::minutes(31));
    b.chief.tick(start + Duration::minutes(62));
    until("one report", || b.jobs.0.lock().unwrap().len() == 1).await;
    let text = b.jobs.0.lock().unwrap()[0].text.clone();
    assert!(text.contains("Scout could not finish: The key is wrong") && text.contains("Run make"), "{text}");
    assert!(!text.contains("My own trouble") && !text.contains("Old trouble"));
}
