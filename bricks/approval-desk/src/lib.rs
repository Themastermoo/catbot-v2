//! Open questions to the person (`approval.ask/v1`).
//!
//! A turn calls [`ApprovalDesk::ask`] and waits. The host shows the question, and calls
//! [`ApprovalDesk::answer`] when the person has decided. Every way to lose a question is a Deny.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};

use approval_port::{ApprovalRulesPort, ApprovalScope};
use async_trait::async_trait;
use tokio::sync::oneshot;
use turn_port::{ApprovalAnswer, ApprovalAsk, ApprovalAskPort};
use uuid::Uuid;

/// Told when a question opens and closes.
pub trait DeskEvents: Send + Sync {
    fn opened(&self, ask: &ApprovalAsk);
    fn closed(&self, ask: &ApprovalAsk, answer: &ApprovalAnswer);
}

pub struct NoEvents;
impl DeskEvents for NoEvents {
    fn opened(&self, _ask: &ApprovalAsk) {}
    fn closed(&self, _ask: &ApprovalAsk, _answer: &ApprovalAnswer) {}
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AnswerError {
    /// Answered already, or its turn is over.
    Gone,
    /// A yes to a question with choices, or a choice where there was none.
    WrongKind,
}

impl std::fmt::Display for AnswerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Gone => "That question is closed.",
            Self::WrongKind => "That answer does not fit the question.",
        })
    }
}

struct Open {
    ask: ApprovalAsk,
    order: u64,
    reply: oneshot::Sender<ApprovalAnswer>,
}

#[derive(Default)]
struct Desk {
    open: HashMap<Uuid, Open>,
    next: u64,
    closed: bool,
}

/// Says which questions the person sees each time, whatever was allowed before.
pub type ShownEachTime = Box<dyn Fn(&ApprovalAsk) -> bool + Send + Sync>;

pub struct ApprovalDesk {
    rules: Arc<dyn ApprovalRulesPort>,
    events: Arc<dyn DeskEvents>,
    each_time: ShownEachTime,
    desk: Mutex<Desk>,
}

impl ApprovalDesk {
    pub fn new(rules: Arc<dyn ApprovalRulesPort>, events: Arc<dyn DeskEvents>) -> Self {
        Self { rules, events, each_time: Box::new(|_| false), desk: Mutex::default() }
    }

    /// No rule answers these questions, and a wider yes to one counts once.
    pub fn showing_each_time(mut self, which: ShownEachTime) -> Self {
        self.each_time = which;
        self
    }

    /// The open questions, oldest first.
    pub fn open(&self) -> Vec<ApprovalAsk> {
        let desk = self.desk();
        let mut all: Vec<&Open> = desk.open.values().collect();
        all.sort_by_key(|o| o.order);
        all.into_iter().map(|o| o.ask.clone()).collect()
    }

    /// The person's answer. "Always" and "for this turn" also answer the other open questions
    /// that they cover.
    pub fn answer(&self, ask_id: Uuid, answer: ApprovalAnswer) -> Result<(), AnswerError> {
        let open = {
            let mut desk = self.desk();
            let ask = &desk.open.get(&ask_id).ok_or(AnswerError::Gone)?.ask;
            let choice = matches!(answer, ApprovalAnswer::Choice { .. });
            let deny = matches!(answer, ApprovalAnswer::Deny { .. });
            if !deny && choice == ask.choices.is_empty() {
                return Err(AnswerError::WrongKind);
            }
            desk.open.remove(&ask_id).ok_or(AnswerError::Gone)?
        };
        let ask = open.ask.clone();
        let answer = if answer.allows() && (self.each_time)(&ask) { ApprovalAnswer::AllowOnce } else { answer };
        let scope = match &answer {
            ApprovalAnswer::AllowTurn => Some(ApprovalScope::ForThisRequest { turn_id: ask.turn_id }),
            ApprovalAnswer::Always => {
                Some(ApprovalScope::AlwaysForBot { bot_id: ask.bot_id.clone(), action_kind: ask.action_kind.clone() })
            }
            _ => None,
        };
        let remembered = scope.is_some_and(|s| self.rules.remember(&ask.bot_id, &ask.action_kind, &s));
        self.finish(open, answer);
        if remembered {
            let covered: Vec<Open> = {
                let mut desk = self.desk();
                let ids: Vec<Uuid> = desk
                    .open
                    .values()
                    .filter(|o| o.ask.bot_id == ask.bot_id && self.rule_for(&o.ask).is_some())
                    .map(|o| o.ask.ask_id)
                    .collect();
                ids.iter().filter_map(|id| desk.open.remove(id)).collect()
            };
            for open in covered {
                self.finish(open, ApprovalAnswer::AllowOnce);
            }
        }
        Ok(())
    }

    /// The turn is over: its questions are denied and what was allowed for it is forgotten.
    pub fn end_turn(&self, turn_id: Uuid) {
        self.deny_where("the turn stopped", |ask| ask.turn_id == turn_id);
        self.rules.forget_turn(turn_id);
    }

    /// The host is closing: every question, open or still to come, is denied.
    pub fn close(&self) {
        self.desk().closed = true;
        self.deny_where("Catbot is closing", |_| true);
    }

    fn deny_where(&self, why: &str, which: impl Fn(&ApprovalAsk) -> bool) {
        let gone: Vec<Open> = {
            let mut desk = self.desk();
            let ids: Vec<Uuid> = desk.open.values().filter(|o| which(&o.ask)).map(|o| o.ask.ask_id).collect();
            ids.iter().filter_map(|id| desk.open.remove(id)).collect()
        };
        for open in gone {
            self.finish(open, ApprovalAnswer::Deny { reason: Some(why.into()) });
        }
    }

    /// Writes the answer down, wakes the turn, and tells the host.
    fn finish(&self, open: Open, answer: ApprovalAnswer) {
        let answer = self.written(&open.ask, answer);
        self.events.closed(&open.ask, &answer);
        let _ = open.reply.send(answer);
    }

    /// A yes that is not in the audit log is not a yes.
    fn written(&self, ask: &ApprovalAsk, answer: ApprovalAnswer) -> ApprovalAnswer {
        let word = match &answer {
            ApprovalAnswer::AllowOnce => "allow:once",
            ApprovalAnswer::AllowTurn => "allow:turn",
            ApprovalAnswer::Always => "allow:always",
            ApprovalAnswer::Choice { .. } => "answered",
            ApprovalAnswer::Deny { .. } => "deny",
        };
        if self.rules.record(ask.ask_id, &ask.bot_id, &ask.action_kind, &ask.summary, word) || !answer.allows() {
            answer
        } else {
            ApprovalAnswer::Deny { reason: Some("the audit log could not be written".into()) }
        }
    }

    fn rule_for(&self, ask: &ApprovalAsk) -> Option<ApprovalAnswer> {
        if !ask.choices.is_empty() || (self.each_time)(ask) {
            return None;
        }
        self.rules.allowed(ask.turn_id, &ask.bot_id, &ask.action_kind).map(|scope| match scope {
            ApprovalScope::AlwaysForBot { .. } => ApprovalAnswer::Always,
            _ => ApprovalAnswer::AllowTurn,
        })
    }

    fn desk(&self) -> MutexGuard<'_, Desk> {
        self.desk.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// A turn that stops drops its question here: it closes as denied.
struct Waiting<'a> {
    desk: &'a ApprovalDesk,
    ask_id: Uuid,
}

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        let left = self.desk.desk().open.remove(&self.ask_id);
        if let Some(open) = left {
            self.desk.finish(open, ApprovalAnswer::Deny { reason: Some("the turn stopped".into()) });
        }
    }
}

#[async_trait]
impl ApprovalAskPort for ApprovalDesk {
    async fn ask(&self, ask: ApprovalAsk) -> ApprovalAnswer {
        let closing = || ApprovalAnswer::Deny { reason: Some("Catbot is closing".into()) };
        if self.desk().closed {
            return self.written(&ask, closing());
        }
        if let Some(answer) = self.rule_for(&ask) {
            return self.written(&ask, answer);
        }
        let (reply, answer) = oneshot::channel();
        let ask_id = ask.ask_id;
        {
            let mut desk = self.desk();
            if desk.closed || desk.open.contains_key(&ask_id) {
                return ApprovalAnswer::Deny { reason: Some("this question could not be asked".into()) };
            }
            let order = desk.next;
            desk.next += 1;
            desk.open.insert(ask_id, Open { ask: ask.clone(), order, reply });
        }
        let _waiting = Waiting { desk: self, ask_id };
        self.events.opened(&ask);
        answer.await.unwrap_or_else(|_| closing())
    }
}
