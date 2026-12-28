//! Teamwork and automation, put together: hand-offs, channels, schedules, triggers, tasks, the Inbox,
//! bursts, reviews and the Chief of Staff.
//!
//! Each brick is optional. One that cannot start turns off only its own part.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use agent_team::SqliteAgentTeam;
use automation_hub::{Channels, Triggers};
use burst::Bursts;
use catbot_foundation::{EventBus, FoundationEvent};
use chat_hub::{SqliteChatHub, TurnRunner};
use chief::Chief;
use chrono::Utc;
use crew_port::{ChannelSayPort, CrewLinks, JobRunPort, NewsPort, NoNews, SteerPort, TurnSlot};
use engine_hub::EngineHub;
use inbox::Inbox;
use job_runs::JobRuns;
use review_check::ReviewCheck;
use schedules::Schedules;
use serde_json::Value;
use sql_ledger::SqlLedger;
use task_board::TaskBoard;
use team_runner::TeamRunner;
use tokio::sync::broadcast::error::RecvError;
use tokio::task::JoinHandle;
use turn_port::{ApprovalAsk, ApprovalAskPort, ToolProviderPort, TurnOrigin, TurnRunnerPort};
use uuid::Uuid;

use crate::team_links::{HostCrew, HostDesk, HostEvents};

/// What `TeamDesk` is built from.
pub struct TeamParts {
    pub ledger: Arc<Mutex<SqlLedger>>,
    pub bus: EventBus,
    pub agent_team: Arc<SqliteAgentTeam>,
    pub chat_hub: Arc<SqliteChatHub>,
    pub engine_hub: Arc<EngineHub>,
    pub chief_bot_id: Arc<Mutex<Option<String>>>,
}

pub struct TeamDesk {
    pub agent_team: Arc<SqliteAgentTeam>,
    pub crew: Arc<HostCrew>,
    pub runner: TeamRunner,
    pub inbox: Option<Arc<Inbox>>,
    pub channels: Option<Channels>,
    pub triggers: Option<Triggers>,
    pub schedules: Option<Schedules>,
    pub board: Option<TaskBoard>,
    pub bursts: Option<Bursts>,
    pub reviews: Option<Arc<ReviewCheck>>,
    pub chief: Option<Chief>,
    jobs: Option<Arc<JobRuns>>,
    desk: Arc<HostDesk>,
    turns: Arc<TurnSlot>,
    bus: EventBus,
    /// Who started the turns that run now.
    origins: Mutex<HashMap<Uuid, TurnOrigin>>,
    /// Desktop app names seen on the last poll (for `TriggerKind::App` opened/closed events).
    seen_apps: Mutex<Option<HashSet<String>>>,
    tasks: Mutex<Vec<JoinHandle<()>>>,
}

fn part<T, E: std::fmt::Display>(name: &str, made: Result<T, E>) -> Option<T> {
    made.map_err(|e| eprintln!("catbot-v2: {name} is off: {e}")).ok()
}

impl TeamDesk {
    pub fn new(parts: TeamParts) -> Self {
        let TeamParts { ledger, bus, agent_team, chat_hub, engine_hub, chief_bot_id } = parts;
        let crew = Arc::new(HostCrew { hub: chat_hub.clone(), chief_bot_id, ledger: ledger.clone(), engines: engine_hub, reviews: Default::default() });
        let desk = Arc::new(HostDesk { hub: chat_hub, bus: bus.clone(), working: Mutex::default(), runner: Default::default() });
        let events = Arc::new(HostEvents(bus.clone()));
        let turns = Arc::new(TurnSlot::default());
        let inbox = part("the Inbox", Inbox::new(ledger.clone(), events.clone())).map(Arc::new);
        let news: Arc<dyn NewsPort> = match &inbox {
            Some(inbox) => inbox.clone(),
            None => Arc::new(NoNews),
        };
        let links = CrewLinks { crew: crew.clone(), desk: desk.clone(), news, events, turns: turns.clone() };
        let reviews = part("the review check", ReviewCheck::new(ledger.clone(), links.clone())).map(Arc::new);
        if let Some(reviews) = &reviews {
            let _ = crew.reviews.set(reviews.clone());
        }
        let runner = TeamRunner::new(agent_team.clone(), links.clone());
        let jobs = part("saved jobs", JobRuns::new(ledger.clone(), links.clone())).map(Arc::new);
        let channels = part("channels", Channels::new(ledger.clone(), links.clone(), agent_team.clone()));
        let job_port = jobs.clone().map(|j| j as Arc<dyn JobRunPort>);
        let schedules = job_port.clone().and_then(|j| {
            let door = channels.clone().map(|c| Arc::new(c) as Arc<dyn ChannelSayPort>);
            part("schedules", Schedules::new(ledger.clone(), links.clone(), j, door))
        });
        if let (Some(channels), Some(schedules)) = (&channels, &schedules) {
            channels.take_old_jobs(|j| schedules.import(j.id, &j.name, &j.bot_id, &j.prompt, j.next_run_at, j.interval_seconds, j.enabled));
        }
        let triggers = job_port.clone().and_then(|j| part("triggers", Triggers::new(ledger.clone(), links.clone(), j)));
        let chief = job_port.and_then(|j| part("the Chief of Staff", Chief::new(ledger.clone(), links.clone(), j, crew.clone())));
        Self {
            board: part("the task board", TaskBoard::new(ledger.clone(), links.clone())),
            bursts: part("bursts", Bursts::new(ledger, links)),
            agent_team,
            crew,
            runner,
            inbox,
            channels,
            triggers,
            schedules,
            reviews,
            chief,
            jobs,
            desk,
            turns,
            bus,
            origins: Mutex::default(),
            seen_apps: Mutex::default(),
            tasks: Mutex::default(),
        }
    }

    /// The host gives the brick that runs turns and the one that asks the person. Until then work
    /// waits in its queues and team changes are declined.
    pub fn connect(&self, turns: Arc<dyn TurnRunnerPort>, asks: Arc<dyn ApprovalAskPort>, steer: Option<Arc<dyn SteerPort>>) {
        if let Some(chief) = &self.chief {
            chief.connect_asks(asks);
        }
        if let Some(steer) = steer {
            self.runner.connect_steer(steer);
        }
        self.turns.connect(turns);
    }

    /// Lets "is it busy?" be answered by the brick that runs the turns, not only by its events.
    pub fn watch(&self, runner: &Arc<TurnRunner>) {
        let _ = self.desk.runner.set(Arc::downgrade(runner));
    }

    /// The tools that these bricks give to bots.
    pub fn tool_providers(&self) -> Vec<Arc<dyn ToolProviderPort>> {
        let mut out: Vec<Arc<dyn ToolProviderPort>> = vec![Arc::new(self.runner.clone())];
        out.extend(self.inbox.clone().map(|p| p as Arc<dyn ToolProviderPort>));
        out.extend(self.board.clone().map(|p| Arc::new(p) as Arc<dyn ToolProviderPort>));
        out.extend(self.schedules.clone().map(|p| Arc::new(p) as Arc<dyn ToolProviderPort>));
        out.extend(self.triggers.clone().map(|p| Arc::new(p) as Arc<dyn ToolProviderPort>));
        out.extend(self.bursts.clone().map(|p| Arc::new(p) as Arc<dyn ToolProviderPort>));
        out.extend(self.chief.clone().map(|p| Arc::new(p) as Arc<dyn ToolProviderPort>));
        out
    }

    /// Starts the clock and listens to the host's events. Call it once, inside the runtime.
    pub fn start(self: &Arc<Self>) {
        self.start_with(|| {});
    }

    /// `first` runs once the events are heard and before any work starts: chat puts its cut-off
    /// turns in order there, so nothing new begins in front of them.
    pub fn start_with(self: &Arc<Self>, first: impl FnOnce()) {
        self.listen();
        first();
        self.runner.recover();
        let runner = self.runner.clone();
        let runtime = tokio::runtime::Handle::current();
        self.agent_team.when_new(Arc::new(move || {
            let runner = runner.clone();
            runtime.spawn(async move { runner.pump() });
        }));

        let me = Arc::clone(self);
        let clock = tokio::spawn(async move {
            let mut beat = tokio::time::interval(Duration::from_secs(5));
            beat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            let mut count = 0u64;
            loop {
                beat.tick().await;
                me.tick(count);
                count += 1;
            }
        });

        self.tasks.lock().unwrap().push(clock);
    }

    fn listen(self: &Arc<Self>) {
        // Two steps, so that a slow write never makes the bus drop an event.
        let mut heard = self.bus.subscribe();
        let (keep, mut kept) = tokio::sync::mpsc::unbounded_channel::<FoundationEvent>();
        let me = Arc::clone(self);
        let ears = tokio::spawn(async move {
            loop {
                match heard.recv().await {
                    Ok(ev) if ev.topic == "turn.event" => {}
                    Ok(ev) => {
                        if keep.send(ev).is_err() {
                            break;
                        }
                    }
                    // Some went by unheard, perhaps the end of a turn: nobody counts as busy.
                    Err(RecvError::Lagged(_)) => me.desk.working.lock().unwrap().clear(),
                    Err(RecvError::Closed) => break,
                }
            }
        });
        let me = Arc::clone(self);
        let hands = tokio::spawn(async move {
            while let Some(ev) = kept.recv().await {
                me.hear(&ev);
            }
        });
        self.tasks.lock().unwrap().extend([ears, hands]);
    }

    fn tick(&self, count: u64) {
        let now = Utc::now();
        self.runner.pump();
        if let Some(schedules) = &self.schedules {
            schedules.tick(now);
        }
        if let Some(board) = &self.board {
            board.tick();
        }
        if count.is_multiple_of(6)
            && let Some(channels) = &self.channels
        {
            channels.sync_teams();
        }
        if count.is_multiple_of(12)
            && let Some(chief) = &self.chief
        {
            chief.tick(now);
        }
        if count.is_multiple_of(3) {
            self.poll_app_events();
        }
    }

    /// Watches desktop process names when at least one enabled `TriggerKind::App` exists, firing
    /// `opened` and `closed` `AppEvent`s into `automation-hub`. Zero overhead when no app triggers exist.
    fn poll_app_events(&self) {
        use crew_port::{AppEvent, ArrivalsPort, CrewPort};
        let Some(triggers) = &self.triggers else { return; };
        let app_triggers: Vec<_> = triggers
            .list()
            .into_iter()
            .filter(|t| t.enabled && matches!(t.kind, automation_hub::TriggerKind::App))
            .collect();
        if app_triggers.is_empty() {
            return;
        }
        let mut current = HashSet::new();
        #[cfg(target_os = "linux")]
        if let Ok(rd) = std::fs::read_dir("/proc") {
            for entry in rd.flatten() {
                let name = entry.file_name();
                if !name.to_string_lossy().chars().all(|c| c.is_ascii_digit()) {
                    continue;
                }
                if let Ok(comm) = std::fs::read_to_string(entry.path().join("comm")) {
                    let app = comm.trim().to_ascii_lowercase();
                    if !app.is_empty() {
                        current.insert(app);
                    }
                }
            }
        }
        let mut guard = self.seen_apps.lock().unwrap();
        let Some(prev) = guard.replace(current.clone()) else {
            return;
        };
        drop(guard);

        let allowed: Vec<String> = self.crew.bots().into_iter().map(|b| b.id).collect();
        for app in current.difference(&prev) {
            triggers.app_event(&AppEvent {
                app: app.clone(),
                event: "opened".into(),
                data: serde_json::json!({ "app": app, "event": "opened" }),
                allowed_bots: allowed.clone(),
            });
        }
        for app in prev.difference(&current) {
            triggers.app_event(&AppEvent {
                app: app.clone(),
                event: "closed".into(),
                data: serde_json::json!({ "app": app, "event": "closed" }),
                allowed_bots: allowed.clone(),
            });
        }
    }

    /// Passes one event on to the bricks that need it.
    pub fn hear(&self, ev: &FoundationEvent) {
        let p = &ev.payload;
        let id = |key: &str| p[key].as_str().and_then(|s| Uuid::parse_str(s).ok());
        match ev.topic.as_str() {
            "turn.started" => {
                if let (Some(turn), Some(thread)) = (id("turn_id"), id("thread_id")) {
                    let bot = p["bot_id"].as_str().unwrap_or_default().to_string();
                    self.desk.working.lock().unwrap().insert(turn, (thread, bot));
                    if let Ok(origin) = serde_json::from_value(p["origin"].clone()) {
                        self.origins.lock().unwrap().insert(turn, origin);
                    }
                }
            }
            "turn.finished" => self.turn_finished(p, id("turn_id"), id("thread_id")),
            "ask.opened" => {
                if let Ok(ask) = serde_json::from_value::<ApprovalAsk>(p["ask"].clone()) {
                    if let Some(inbox) = &self.inbox {
                        inbox.ask_opened(&ask);
                    }
                    self.runner.ask_opened(ask.ask_id, ask.turn_id);
                    if let Some(chief) = &self.chief {
                        chief.ask_opened(&ask, Utc::now());
                    }
                }
            }
            "ask.closed" => {
                if let Some(ask) = id("ask_id") {
                    if let Some(inbox) = &self.inbox {
                        inbox.ask_closed(ask);
                    }
                    self.runner.ask_closed(ask);
                    if let Some(chief) = &self.chief {
                        chief.ask_closed(ask);
                    }
                }
            }
            "handoff.back" => {
                if let (Some(channels), Some(thread)) = (&self.channels, id("thread_id")) {
                    channels.said_in_seat(thread, p["bot_id"].as_str().unwrap_or_default(), p["text"].as_str().unwrap_or_default());
                }
            }
            _ => {}
        }
        if let Some(triggers) = &self.triggers {
            triggers.event(&ev.topic, p);
        }
    }

    fn turn_finished(&self, p: &Value, turn: Option<Uuid>, thread: Option<Uuid>) {
        let (Some(turn), Some(thread)) = (turn, thread) else { return };
        self.desk.working.lock().unwrap().remove(&turn);
        let origin = self.origins.lock().unwrap().remove(&turn);
        let bot = p["bot_id"].as_str().unwrap_or_default();
        let ok = p["ok"].as_bool().unwrap_or(false);
        let stopped = p["stopped_early"].as_bool().unwrap_or(false);
        let reply = p["message"]["content"].as_str().or(p["message"].as_str()).unwrap_or_default();
        if let Some(chief) = &self.chief
            && (ok || !stopped)
        {
            chief.turn_finished(bot, Some(thread), ok, if ok { reply } else { p["error"].as_str().unwrap_or("it failed") });
        }
        if ok {
            if let Some(board) = &self.board {
                board.turn_finished(thread, turn, stopped, reply);
            }
            if let Some(reviews) = &self.reviews
                && origin == Some(TurnOrigin::Person)
                && !stopped
            {
                reviews.answered(bot, thread, reply);
            }
        }
    }

    /// Stops the work before what it uses closes. What was cut off is marked at the next start.
    pub fn shut_down(&self) {
        for task in self.tasks.lock().unwrap().drain(..) {
            task.abort();
        }
        self.runner.shut_down();
        if let Some(jobs) = &self.jobs {
            jobs.shut_down();
        }
        if let Some(channels) = &self.channels {
            channels.shut_down();
        }
        if let Some(board) = &self.board {
            board.shut_down();
        }
        if let Some(bursts) = &self.bursts {
            bursts.shut_down();
        }
    }
}
