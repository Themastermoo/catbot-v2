use std::sync::{Arc, Mutex};
use std::time::Duration;

use approval_desk::{AnswerError, ApprovalDesk, DeskEvents};
use approval_port::{ApprovalRulesPort, ApprovalScope};
use turn_port::{ApprovalAnswer, ApprovalAsk, ApprovalAskPort};
use uuid::Uuid;

/// Rules in memory: (turn or none, bot, kind).
#[derive(Default)]
struct Rules {
    kept: Mutex<Vec<(Option<Uuid>, String, String)>>,
    log: Mutex<Vec<String>>,
    broken: bool,
}

impl ApprovalRulesPort for Rules {
    fn allowed(&self, turn_id: Uuid, bot_id: &str, kind: &str) -> Option<ApprovalScope> {
        let kept = self.kept.lock().unwrap();
        let (turn, ..) = kept.iter().find(|(t, b, k)| b == bot_id && k == kind && t.is_none_or(|t| t == turn_id))?;
        Some(match turn {
            Some(turn_id) => ApprovalScope::ForThisRequest { turn_id: *turn_id },
            None => ApprovalScope::AlwaysForBot { bot_id: bot_id.into(), action_kind: kind.into() },
        })
    }
    fn remember(&self, bot_id: &str, kind: &str, scope: &ApprovalScope) -> bool {
        let turn = match scope {
            ApprovalScope::ForThisRequest { turn_id } => Some(*turn_id),
            _ => None,
        };
        self.kept.lock().unwrap().push((turn, bot_id.into(), kind.into()));
        true
    }
    fn forget_turn(&self, turn_id: Uuid) {
        self.kept.lock().unwrap().retain(|(t, ..)| *t != Some(turn_id));
    }
    fn record(&self, _: Uuid, _: &str, _: &str, _: &str, decision: &str) -> bool {
        self.log.lock().unwrap().push(decision.into());
        !self.broken
    }
}

#[derive(Default)]
struct Seen(Mutex<Vec<String>>);
impl DeskEvents for Seen {
    fn opened(&self, ask: &ApprovalAsk) {
        self.0.lock().unwrap().push(format!("open {}", ask.action_kind));
    }
    fn closed(&self, ask: &ApprovalAsk, answer: &ApprovalAnswer) {
        self.0.lock().unwrap().push(format!("close {} {}", ask.action_kind, answer.allows()));
    }
}

fn ask(turn_id: Uuid, kind: &str) -> ApprovalAsk {
    ApprovalAsk {
        ask_id: Uuid::new_v4(), turn_id, thread_id: None, bot_id: "b".into(), action_kind: kind.into(),
        summary: "s".into(), detail: "d".into(), choices: vec![],
    }
}

fn desk() -> (Arc<ApprovalDesk>, Arc<Rules>, Arc<Seen>) {
    let (rules, seen) = (Arc::new(Rules::default()), Arc::new(Seen::default()));
    (Arc::new(ApprovalDesk::new(rules.clone(), seen.clone())), rules, seen)
}

fn put(desk: &Arc<ApprovalDesk>, ask: ApprovalAsk) -> tokio::task::JoinHandle<ApprovalAnswer> {
    let desk = desk.clone();
    tokio::spawn(async move { desk.ask(ask).await })
}

async fn until_open(desk: &ApprovalDesk, n: usize) {
    for _ in 0..200 {
        if desk.open().len() == n {
            return;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    panic!("{} questions open, not {n}", desk.open().len());
}

#[tokio::test]
async fn an_answer_wakes_the_turn_and_a_rule_answers_the_next_one() {
    let (desk, rules, seen) = desk();
    let turn = Uuid::new_v4();
    let first = ask(turn, "fs.write");
    let id = first.ask_id;
    let waits = put(&desk, first);
    until_open(&desk, 1).await;
    desk.answer(id, ApprovalAnswer::AllowTurn).unwrap();
    assert_eq!(waits.await.unwrap(), ApprovalAnswer::AllowTurn);
    assert_eq!(desk.answer(id, ApprovalAnswer::AllowOnce), Err(AnswerError::Gone));

    assert_eq!(desk.ask(ask(turn, "fs.write")).await, ApprovalAnswer::AllowTurn, "the same turn is not asked twice");
    desk.end_turn(turn);
    let later = ask(turn, "fs.write");
    let later_id = later.ask_id;
    let waits = put(&desk, later);
    until_open(&desk, 1).await;
    desk.answer(later_id, ApprovalAnswer::Deny { reason: None }).unwrap();
    assert!(!waits.await.unwrap().allows());
    assert_eq!(*rules.log.lock().unwrap(), ["allow:turn", "allow:turn", "deny"]);
    assert_eq!(*seen.0.lock().unwrap(), ["open fs.write", "close fs.write true", "open fs.write", "close fs.write false"]);
}

#[tokio::test]
async fn always_also_answers_the_questions_it_covers() {
    let (desk, ..) = desk();
    let first = ask(Uuid::new_v4(), "x");
    let id = first.ask_id;
    let one = put(&desk, first);
    until_open(&desk, 1).await;
    let (two, other) = (put(&desk, ask(Uuid::new_v4(), "x")), put(&desk, ask(Uuid::new_v4(), "y")));
    until_open(&desk, 3).await;
    desk.answer(id, ApprovalAnswer::Always).unwrap();
    assert!(one.await.unwrap().allows() && two.await.unwrap().allows());
    assert_eq!(desk.open().len(), 1);
    desk.close();
    assert!(!other.await.unwrap().allows());
}

#[tokio::test]
async fn a_stopped_turn_and_a_closing_host_deny() {
    let (desk, rules, _) = desk();
    let turn = Uuid::new_v4();
    let stopped = put(&desk, ask(turn, "x"));
    let dropped = put(&desk, ask(Uuid::new_v4(), "x"));
    until_open(&desk, 2).await;
    desk.end_turn(turn);
    assert!(!stopped.await.unwrap().allows());
    dropped.abort();
    let _ = dropped.await;
    until_open(&desk, 0).await;
    assert_eq!(rules.log.lock().unwrap().len(), 2, "a dropped question is written down too");
    desk.close();
    assert!(!desk.ask(ask(turn, "x")).await.allows());
}

#[tokio::test]
async fn answers_must_fit_and_a_yes_must_be_written_down() {
    let (desk, rules, _) = desk();
    rules.remember("b", "pick", &ApprovalScope::AlwaysForBot { bot_id: "b".into(), action_kind: "pick".into() });
    let mut question = ask(Uuid::new_v4(), "pick");
    question.choices = vec!["red".into()];
    let id = question.ask_id;
    let waits = put(&desk, question);
    until_open(&desk, 1).await;
    assert_eq!(desk.answer(id, ApprovalAnswer::Always), Err(AnswerError::WrongKind));
    desk.answer(id, ApprovalAnswer::Choice { text: "blue".into() }).unwrap();
    assert_eq!(waits.await.unwrap(), ApprovalAnswer::Choice { text: "blue".into() });

    let desk = Arc::new(ApprovalDesk::new(Arc::new(Rules { broken: true, ..Default::default() }), Arc::new(Seen::default())));
    let plain = ask(Uuid::new_v4(), "x");
    let id = plain.ask_id;
    let waits = put(&desk, plain);
    until_open(&desk, 1).await;
    desk.answer(id, ApprovalAnswer::AllowOnce).unwrap();
    assert!(!waits.await.unwrap().allows());
}

#[tokio::test]
async fn some_questions_are_shown_each_time_whatever_was_allowed() {
    let rules = Arc::new(Rules::default());
    let desk = Arc::new(ApprovalDesk::new(rules.clone(), Arc::new(Seen::default())).showing_each_time(Box::new(|a| a.action_kind.starts_with("email.send:"))));
    let turn = Uuid::new_v4();
    rules.kept.lock().unwrap().push((None, "b".into(), "email.send:1".into()));
    for says in [ApprovalAnswer::Always, ApprovalAnswer::AllowTurn] {
        let (d, a) = (desk.clone(), ask(turn, "email.send:1"));
        let id = a.ask_id;
        let waits = tokio::spawn(async move { d.ask(a).await });
        while desk.open().is_empty() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        desk.answer(id, says).unwrap();
        assert_eq!(waits.await.unwrap(), ApprovalAnswer::AllowOnce);
        assert_eq!(rules.log.lock().unwrap().last().unwrap(), "allow:once");
    }
    assert_eq!(rules.kept.lock().unwrap().len(), 1, "nothing new was remembered");
}
