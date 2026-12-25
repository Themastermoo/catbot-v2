use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use approval_port::{ApprovalDecision, ApprovalError, ApprovalPort, ApprovalRequest};
use async_trait::async_trait;
use serde_json::json;
use skills_runner::{Given, SkillDefinition, SkillLibrary, SkillStep, SkillTools, SqliteSkillsRunner};
use sql_ledger::SqlLedger;
use turn_port::{ApprovalAnswer, ApprovalAsk, ApprovalAskPort, ToolContext, ToolProviderPort};
use uuid::Uuid;

const SKILL: &str = "---\nname: bed-plan\ndescription: Lay out garden beds\n  from a sketch.\n---\n\n# Bed plan\n\nMeasure first.\n";

struct Nobody;
impl ApprovalPort for Nobody {
    fn decide(&self, _: &ApprovalRequest) -> Result<ApprovalDecision, ApprovalError> {
        Err(ApprovalError::Unavailable)
    }
}

/// Gives its answers in order, then yes.
struct Person(Mutex<Vec<bool>>, Mutex<Vec<ApprovalAsk>>);
#[async_trait]
impl ApprovalAskPort for Person {
    async fn ask(&self, ask: ApprovalAsk) -> ApprovalAnswer {
        self.1.lock().unwrap().push(ask);
        let mut next = self.0.lock().unwrap();
        if next.is_empty() || next.remove(0) { ApprovalAnswer::AllowOnce } else { ApprovalAnswer::Deny { reason: None } }
    }
}

struct Set {
    tools: SkillTools,
    library: Arc<SkillLibrary>,
    runner: Arc<SqliteSkillsRunner>,
    person: Arc<Person>,
    tmp: tempfile::TempDir,
}

fn set(answers: &[bool]) -> Set {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::create_dir(tmp.path().join("work")).unwrap();
    let ledger = Arc::new(Mutex::new(SqlLedger::open_in_memory().unwrap()));
    let runner = Arc::new(SqliteSkillsRunner::new(Arc::clone(&ledger), Arc::new(Nobody)).unwrap());
    let http = reqwest::Client::new();
    let library = Arc::new(SkillLibrary::new(ledger, tmp.path().join("skills"), http.clone()));
    let person = Arc::new(Person(Mutex::new(answers.to_vec()), Mutex::default()));
    Set { tools: SkillTools::new(Arc::clone(&library), Arc::clone(&runner), person.clone(), http), library, runner, person, tmp }
}

impl Set {
    fn work(&self) -> PathBuf {
        self.tmp.path().join("work")
    }
    fn ctx(&self, bot: &str) -> ToolContext {
        ToolContext { bot_id: bot.into(), thread_id: None, turn_id: Uuid::new_v4(), approval_mode: "default".into(), workspace_dir: self.work() }
    }
    fn script(&self, steps: &[(&str, bool)]) {
        let steps = steps.iter().map(|(a, gate)| SkillStep { name: a.split(' ').next().unwrap().into(), action: a.to_string(), human_gate: *gate }).collect();
        self.runner.save_scripts(&[SkillDefinition { skill_id: "pack".into(), name: "Pack".into(), description: "Packs it.".into(), steps, usage_count: 0 }]).unwrap();
        self.runner.set_given("pack", &Given { enabled: true, bot_ids: vec!["ada".into()] }).unwrap();
    }
}

#[tokio::test]
async fn a_brought_in_skill_is_off_until_switched_on_and_only_its_bots_read_it() {
    let s = set(&[]);
    let from = s.tmp.path().join("from");
    std::fs::create_dir_all(from.join("refs")).unwrap();
    std::fs::write(from.join("SKILL.md"), SKILL).unwrap();
    std::fs::write(from.join("refs/sizes.md"), "4 by 8").unwrap();
    std::fs::write(s.tmp.path().join("private"), "no").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(s.tmp.path().join("private"), from.join("link")).unwrap();
    let skill = s.library.import_folder(&from).unwrap();
    assert!(!skill.enabled && skill.description == "Lay out garden beds from a sketch.");
    s.library.change("bed-plan", None, Some(vec!["ada".into()])).unwrap();
    assert!(s.library.instructions_for("ada").is_empty(), "chosen but still off");
    s.library.change("bed-plan", Some(true), None).unwrap();
    assert!(s.library.instructions_for("ada").contains("- bed-plan: Lay out") && s.library.instructions_for("bob").is_empty());

    let read = |bot: &'static str, file: &'static str| {
        let s = &s;
        async move { s.tools.call(&s.ctx(bot), "skill_read", &json!({ "name": "bed-plan", "file": file })).await.text }
    };
    let whole = read("ada", "").await;
    assert!(whole.contains("Measure first.") && whole.contains("refs/sizes.md") && !whole.contains("link"));
    assert_eq!(read("ada", "refs/sizes.md").await, "4 by 8");
    #[cfg(unix)]
    std::os::unix::fs::symlink(s.tmp.path().join("private"), s.tmp.path().join("skills/bed-plan/sly")).unwrap();
    for bad in ["../../private", "sly", "/etc/hostname"] {
        assert!(read("ada", bad).await.contains("has no file"), "{bad}");
    }
    assert!(read("bob", "").await.contains("no skill"));
    assert_eq!(s.library.command("ada", "/bed-plan two beds").unwrap(), "Use your skill “bed-plan” for this: read it with skill_read and follow it. The request: two beds");
    assert!(s.library.command("ada", "/other x").is_none() && s.library.command("bob", "/bed-plan").is_none());
}

#[test]
fn a_folder_nobody_added_is_off() {
    let s = set(&[]);
    std::fs::create_dir_all(s.tmp.path().join("skills/bed-plan")).unwrap();
    std::fs::write(s.tmp.path().join("skills/bed-plan/SKILL.md"), SKILL).unwrap();
    assert!(!s.library.list()[0].enabled);
    assert!(s.library.save(SKILL, "you", true, false).is_err());
    assert!(s.library.save("---\nname: ../x\ndescription: d\n---\n", "you", true, false).is_err());
    s.library.remove("bed-plan").unwrap();
    assert!(s.library.list().is_empty());
}

#[tokio::test]
async fn an_offered_skill_is_saved_only_after_a_yes() {
    let s = set(&[false, true]);
    assert!(!s.tools.call(&s.ctx("ada"), "skill_offer", &json!({ "text": SKILL })).await.ok);
    assert!(s.library.list().is_empty());
    assert!(s.tools.call(&s.ctx("ada"), "skill_offer", &json!({ "text": SKILL })).await.ok);
    assert!(s.person.1.lock().unwrap()[0].detail.contains("Measure first."));
    assert_eq!(s.library.of_bot("ada").len(), 1);
}

#[tokio::test]
async fn a_script_skill_asks_shows_its_steps_and_asks_again_at_a_gate() {
    let s = set(&[true, false]);
    s.script(&[("touch one", false), ("touch two", true)]);
    assert!(s.tools.tools(&s.ctx("bob")).await.iter().all(|t| t.name != "skill_run"));
    assert!(!s.tools.call(&s.ctx("bob"), "skill_run", &json!({ "name": "pack" })).await.ok);
    let half = s.tools.call(&s.ctx("ada"), "skill_run", &json!({ "name": "pack" })).await;
    assert!(!half.ok && s.work().join("one").exists() && !s.work().join("two").exists(), "{}", half.text);
    let asked = s.person.1.lock().unwrap()[0].detail.clone();
    assert!(asked.contains("1. touch: touch one") && asked.contains("2. touch: touch two"));
    let run = half.text.split("run_id ").nth(1).unwrap().trim_end_matches('.').to_string();
    assert!(!s.tools.call(&s.ctx("bob"), "skill_run", &json!({ "run_id": run })).await.ok, "not bob's run");
    assert!(s.tools.call(&s.ctx("ada"), "skill_run", &json!({ "run_id": run })).await.ok);
    assert!(s.work().join("two").exists());
}

#[tokio::test]
async fn a_failed_step_says_why_and_the_run_goes_on_from_it() {
    let s = set(&[]);
    s.script(&[("touch one", false), ("cat needed", false)]);
    let failed = s.tools.call(&s.ctx("ada"), "skill_run", &json!({ "name": "pack" })).await;
    assert!(!failed.ok && failed.text.contains("Step 2") && failed.text.contains("needed"), "{}", failed.text);
    std::fs::remove_file(s.work().join("one")).unwrap();
    std::fs::write(s.work().join("needed"), "here it is").unwrap();
    let run = failed.text.split("run_id ").nth(1).unwrap().trim_end_matches('.');
    let done = s.tools.call(&s.ctx("ada"), "skill_run", &json!({ "run_id": run })).await;
    assert!(done.ok && done.text.contains("here it is"), "{}", done.text);
    assert!(!s.work().join("one").exists(), "the first step wasn't run again");
}

#[tokio::test]
async fn a_step_that_needs_a_shell_runs_nothing() {
    let s = set(&[]);
    s.script(&[("touch one", false), ("touch two; touch three", false)]);
    assert!(!s.tools.call(&s.ctx("ada"), "skill_run", &json!({ "name": "pack" })).await.ok);
    assert!(!s.work().join("one").exists() && s.person.1.lock().unwrap().is_empty());
}
