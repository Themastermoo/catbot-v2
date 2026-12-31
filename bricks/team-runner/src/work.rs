//! One hand-off's work, and its report's way back.

use std::sync::Arc;
use std::sync::atomic::Ordering;

use crew_port::{News, NewsKind, clip, short};
use serde_json::json;
use team_port::{Handoff, HandoffChange, HandoffKind, HandoffState};
use tokio::sync::watch;
use turn_port::{NoObserver, TurnError, TurnOrigin, TurnRequest, TurnRunnerPort};
use uuid::Uuid;

use crate::{Live, ReportTurn, TeamRunner, key};

/// The most of one report that goes back.
const REPORT_MAX: usize = 20_000;

enum Next {
    /// Its reply is the report.
    Finish,
    /// It waits for hand-offs of its own.
    Park,
    /// More words for its bot first.
    Again(String),
}

impl TeamRunner {
    pub(crate) async fn work(&self, h: Handoff) {
        let inner = &self.inner;
        let Some(bot) = inner.links.crew.bot(&h.to_bot).filter(|b| !b.archived) else {
            inner.end(&h, HandoffState::Failed, None, Some("Its bot is gone.".into()), false);
            return self.settled(h.task_id);
        };
        let from = inner.links.crew.name_of(&h.from_bot);
        let thread = {
            let _lock = inner.opening_chat.lock().unwrap();
            let known = h
                .thread_id
                .filter(|t| inner.links.desk.exists(*t))
                .or_else(|| self.existing_private_chat(&h.from_bot, &h.to_bot));
            let thread = match known {
                Some(thread) => thread,
                None => match inner.links.desk.open_chat(&bot.id, &format!("{from} ↔ {}", bot.name)) {
                    Ok(thread) => thread,
                    Err(why) => {
                        inner.end(&h, HandoffState::Failed, None, Some(why), true);
                        return self.settled(h.task_id);
                    }
                },
            };
            if inner.set(h.task_id, HandoffChange { thread_id: Some(thread), ..HandoffChange::default() }).is_none() {
                return self.pump();
            }
            thread
        };
        if let Some(asked_in) = h.from_thread {
            let detail = json!({ "handoff_id": h.task_id, "thread_id": thread, "bot_id": bot.id });
            inner.links.desk.note(asked_in, &format!("{from} asked {}.", bot.name), &detail);
        }
        self.run(h.task_id, thread, opening(&h, &from)).await;
    }

    /// Runs the bot in the hand-off's chat until it has finished, waits, or was stopped.
    async fn run(&self, task_id: Uuid, thread: Uuid, mut text: String) {
        let inner = &self.inner;
        while let Some(h) = inner.store.get(task_id).filter(|h| !h.state.ended()) {
            let turn_id = h.turn_id.unwrap_or_else(Uuid::new_v4);
            let (cancel, stop) = watch::channel(false);
            inner.live.lock().unwrap().insert(task_id, Live { turn_id, cancel });
            // Stopped just before its turn was listed.
            if inner.set(task_id, HandoffChange { turn_id: Some(Some(turn_id)), ..HandoffChange::default() }).is_none_or(|h| h.state.ended()) {
                inner.live.lock().unwrap().remove(&task_id);
                break;
            }
            let request = TurnRequest {
                turn_id,
                bot_id: h.to_bot.clone(),
                thread_id: Some(thread),
                text,
                attachments: Vec::new(),
                origin: TurnOrigin::Handoff { task_id, from_bot: h.from_bot.clone() },
                engine_id: None,
                model: None,
                cancel: stop,
            };
            let outcome = inner.links.turns.run_turn(request, Arc::new(NoObserver)).await;
            if inner.closing.load(Ordering::SeqCst) {
                return;
            }
            let next = {
                // A report that comes in now is seen here, or by `bring_back` after this.
                let _one = inner.deciding.lock().unwrap();
                inner.live.lock().unwrap().remove(&task_id);
                let next = match &outcome {
                    Ok(_) => self.next(task_id),
                    Err(_) => Next::Finish,
                };
                if matches!(next, Next::Park) {
                    inner.set(task_id, HandoffChange { turn_id: Some(None), ..HandoffChange::default() });
                }
                next
            };
            match next {
                Next::Again(more) => {
                    text = more;
                    continue;
                }
                Next::Park => break,
                Next::Finish => {}
            }
            let Some(h) = inner.store.get(task_id) else { break };
            match outcome {
                Ok(done) => {
                    // What it gave with the `report` tool, else its reply.
                    let report = h.report.clone().filter(|r| !r.trim().is_empty()).unwrap_or(done.reply);
                    let report = report.trim().to_string();
                    if report.is_empty() {
                        inner.end(&h, HandoffState::Failed, None, Some("It ended without an answer.".into()), true);
                    } else if done.stopped_early && h.report.is_none() {
                        inner.end(&h, HandoffState::Stopped, Some(clip(&report, REPORT_MAX)), Some("It stopped before it was finished.".into()), true);
                    } else {
                        inner.end(&h, HandoffState::Done, Some(clip(&report, REPORT_MAX)), None, false);
                    }
                }
                Err(TurnError::Stopped) => {
                    inner.end(&h, HandoffState::Stopped, None, Some("It was stopped.".into()), true);
                }
                Err(why) => {
                    inner.end(&h, HandoffState::Failed, None, Some(short(&why.to_string(), 300)), true);
                }
            }
            break;
        }
        self.settled(task_id);
    }

    /// What a hand-off does after a turn that went well.
    fn next(&self, task_id: Uuid) -> Next {
        let store = &self.inner.store;
        let words = store.take_words(task_id);
        if !words.is_empty() {
            return Next::Again(format!("The person says about this work:\n\n{}", words.join("\n\n")));
        }
        let Some(h) = store.get(task_id) else { return Next::Finish };
        let mine: Vec<Handoff> = store.of_root(h.root_id).into_iter().filter(|c| c.parent_id == Some(task_id)).collect();
        if mine.iter().any(|c| !c.state.ended()) {
            return Next::Park;
        }
        let back: Vec<Handoff> = mine.into_iter().filter(|c| !c.reported).collect();
        if back.is_empty() {
            return Next::Finish;
        }
        self.reported(&back);
        Next::Again(self.said(&back, true))
    }

    fn reported(&self, back: &[Handoff]) {
        for c in back {
            self.inner.set(c.task_id, HandoffChange { reported: Some(true), ..HandoffChange::default() });
        }
    }

    /// A hand-off ended (or its bot waits): bring its report back, and give its place to the next.
    pub(crate) fn settled(&self, task_id: Uuid) {
        if let Some(h) = self.inner.store.get(task_id).filter(|h| h.state.ended()) {
            match h.state {
                HandoffState::Failed if h.can_retry => self.inner.needs_fixing(&h, h.error.as_deref().unwrap_or("It failed.")),
                HandoffState::Done => self.inner.links.news.settle(&key(task_id)),
                _ => {}
            }
            self.bring_back(&h);
        }
        if tokio::runtime::Handle::try_current().is_ok() {
            self.pump();
        }
    }

    /// Takes a report to the bot that asked, once everything that it asked for in that turn is in.
    pub(crate) fn bring_back(&self, h: &Handoff) {
        let inner = &self.inner;
        // The bot waits for it inside its own turn.
        if let Some(asker) = inner.askers.lock().unwrap().remove(&h.task_id) {
            let _ = asker.send(h.clone());
            self.reported(std::slice::from_ref(h));
            return;
        }
        let asker = inner.links.crew.bot(&h.from_bot);
        let (Some(asker), Some(thread)) = (asker, h.from_thread) else {
            if !h.reported {
                self.tell_person(h);
            }
            return self.reported(std::slice::from_ref(h));
        };
        if !inner.links.turns.ready() {
            return;
        }
        let spot = (thread, h.from_turn);
        let (back, parent) = {
            let _one = inner.deciding.lock().unwrap();
            let same: Vec<Handoff> = inner
                .store
                .of_root(h.root_id)
                .into_iter()
                .filter(|c| c.from_thread == h.from_thread && c.from_turn == h.from_turn)
                .filter(|c| !inner.askers.lock().unwrap().contains_key(&c.task_id))
                .collect();
            if same.iter().any(|c| !c.state.ended()) {
                return;
            }
            let back: Vec<Handoff> = same.into_iter().filter(|c| !c.reported).collect();
            if back.is_empty() {
                return;
            }
            let parent = h.parent_id.and_then(|p| inner.store.get(p));
            if let Some(p) = &parent {
                if p.state.ended() {
                    // Nobody waits for it now.
                    return self.reported(&back);
                }
                // Its bot is still at work: it gets the report when this turn ends.
                if inner.live.lock().unwrap().contains_key(&p.task_id) || p.turn_id.is_some() {
                    return;
                }
                let others = inner.store.of_root(h.root_id).into_iter().any(|c| c.parent_id == Some(p.task_id) && !c.state.ended());
                if others {
                    return;
                }
                self.reported(&back);
                // Its place is kept from here, so that a second report does not start it twice.
                inner.set(p.task_id, HandoffChange { turn_id: Some(Some(Uuid::new_v4())), ..HandoffChange::default() });
            } else if !inner.reporting.lock().unwrap().insert(spot) {
                return;
            }
            (back, parent)
        };
        let me = self.clone();
        let text = self.said(&back, parent.is_some());
        let h = h.clone();
        tokio::spawn(async move {
            match parent {
                // In the middle of a chain: the bot goes on with its own hand-off.
                Some(p) => {
                    if let Some(own) = p.thread_id {
                        me.run(p.task_id, own, text).await;
                    }
                }
                None => {
                    me.go_on(&asker.id, thread, &h, &back, text).await;
                    me.inner.reporting.lock().unwrap().remove(&spot);
                }
            }
        });
    }

    /// The bot that asked goes on in its own chat with what came back.
    async fn go_on(&self, asker: &str, thread: Uuid, h: &Handoff, back: &[Handoff], text: String) {
        let inner = &self.inner;
        let turn_id = Uuid::new_v4();
        let (cancel, stop) = watch::channel(false);
        // It may hand on again, within the same limits.
        inner.report_turns.lock().unwrap().insert(turn_id, ReportTurn { root_id: h.root_id, depth: h.depth - 1, cancel });
        let request = TurnRequest {
            turn_id,
            bot_id: asker.into(),
            thread_id: Some(thread),
            text,
            attachments: Vec::new(),
            origin: TurnOrigin::Handoff { task_id: h.task_id, from_bot: h.to_bot.clone() },
            engine_id: None,
            model: None,
            cancel: stop,
        };
        let outcome = inner.links.turns.run_turn(request, Arc::new(NoObserver)).await;
        inner.report_turns.lock().unwrap().remove(&turn_id);
        // Cut off: the report is sent again at the next start.
        if inner.closing.load(Ordering::SeqCst) {
            return;
        }
        self.reported(back);
        if let Ok(done) = &outcome {
            // The chat may stand for another place, such as a channel: the host passes this on.
            inner.links.events.publish("handoff.back", json!({ "thread_id": thread, "bot_id": asker, "text": done.reply }));
        }
        if let Err(why) = outcome
            && why != TurnError::Stopped
        {
            let name = inner.links.crew.name_of(asker);
            inner.links.news.tell(News {
                kind: NewsKind::NeedsFixing,
                title: format!("{name} could not go on after a hand-off"),
                body: format!("{why}. The report is in the hand-off's chat."),
                bot_id: Some(asker.into()),
                thread_id: h.thread_id,
                key: None,
            });
        }
    }

    /// Nobody but the person waits for this one.
    fn tell_person(&self, h: &Handoff) {
        if h.state != HandoffState::Done {
            return;
        }
        self.inner.links.news.tell(News {
            kind: NewsKind::News,
            title: format!("{} finished: {}", self.inner.links.crew.name_of(&h.to_bot), short(&h.goal, 80)),
            body: clip(h.report.as_deref().unwrap_or_default(), 2000),
            bot_id: Some(h.to_bot.clone()),
            thread_id: h.thread_id,
            key: None,
        });
    }

    /// What the bot that asked is told.
    fn said(&self, back: &[Handoff], in_chain: bool) -> String {
        let crew = &self.inner.links.crew;
        let mut parts = Vec::new();
        let mut review = Vec::new();
        for h in back {
            let name = crew.name_of(&h.to_bot);
            let what = match (h.state, &h.report) {
                (HandoffState::Done, Some(report)) => {
                    if crew.bot(&h.to_bot).is_some_and(|b| b.review) {
                        review.push(name.clone());
                    }
                    report.clone()
                }
                (_, report) => {
                    let why = h.error.as_deref().unwrap_or("It ended early.");
                    match report {
                        Some(part) => format!("(Not finished: {why})\n{part}"),
                        None => format!("(No report: {why})"),
                    }
                }
            };
            parts.push(format!("[{name}, on \"{}\", hand-off {}]:\n{what}", short(&h.goal, 100), h.task_id));
        }
        let mut text = parts.join("\n\n");
        if !review.is_empty() {
            text.push_str(&format!(
                "\n\n({} has the review check on: look the work over first. If something is wrong or missing, delegate it again with `follow_up_to`.)",
                review.join(" and ")
            ));
        }
        text.push_str(if in_chain {
            "\n\n(That is what came back on what you asked. Go on with your own work. Your reply is your report.)"
        } else {
            "\n\n(That is what came back on what you asked. Go on with it. Tell the person briefly what you learned and what happens next.)"
        });
        text
    }
}

fn opening(h: &Handoff, from: &str) -> String {
    let context = match &h.context {
        serde_json::Value::Null => String::new(),
        serde_json::Value::String(s) if s.trim().is_empty() => String::new(),
        serde_json::Value::String(s) => format!("\n\nWhat you need to know:\n{s}"),
        serde_json::Value::Object(o) if o.is_empty() => String::new(),
        other => format!("\n\nWhat you need to know:\n{other}"),
    };
    match h.kind {
        HandoffKind::Delegate => format!(
            "{from} handed this to you, on the person's behalf:\n\n{}{context}\n\n(Your reply goes back to {from} as your report. End with a clear result.)",
            h.goal
        ),
        HandoffKind::Consult => format!("{from} asks you, and waits for the answer:\n\n{}{context}\n\n(Answer briefly. Your reply goes straight to {from}.)", h.goal),
    }
}
