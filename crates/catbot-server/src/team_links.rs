//! Joins the teamwork and automation bricks to the bricks that keep bots and chats, and to the event
//! bus. Adapters only.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock, Weak};

use catbot_foundation::{EventBus, FoundationEvent};
use async_trait::async_trait;
use chat_hub::{BotProfile, NewMessage, SqliteChatHub, ThreadPatch, TurnRunner};
use chief::{BotSettings, TeamAdminPort};
use crew_port::{BotCard, ChatDeskPort, CrewPort, EventPort, SteerPort, TeamCard};
use engine_hub::EngineHub;
use review_check::ReviewCheck;
use serde_json::{Value, json};
use sql_ledger::SqlLedger;
use uuid::Uuid;

/// Archived bots, as a list of ids. Bot profiles do not have a place for it yet.
const ARCHIVED_KEY: &str = "team.archived_bots";

pub struct HostCrew {
    pub(crate) hub: Arc<SqliteChatHub>,
    pub(crate) chief_bot_id: Arc<Mutex<Option<String>>>,
    pub(crate) ledger: Arc<Mutex<SqlLedger>>,
    pub(crate) engines: Arc<EngineHub>,
    pub(crate) reviews: OnceLock<Arc<ReviewCheck>>,
}

impl HostCrew {
    pub fn archived(&self) -> Vec<String> {
        let kept = self.ledger.lock().unwrap().get_setting(ARCHIVED_KEY);
        kept.ok().flatten().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
    }

    pub fn set_archived(&self, bot_id: &str, archived: bool) -> Result<(), String> {
        let mut list = self.archived();
        list.retain(|b| b != bot_id);
        if archived {
            list.push(bot_id.into());
        }
        let text = serde_json::to_string(&list).map_err(|e| e.to_string())?;
        self.ledger.lock().unwrap().set_setting(ARCHIVED_KEY, &text).map_err(|e| e.to_string())
    }
}

impl CrewPort for HostCrew {
    fn bots(&self) -> Vec<BotCard> {
        let chief = self.chief_bot_id.lock().unwrap().clone();
        let archived = self.archived();
        let reviewed = self.reviews.get().map(|r| r.bots()).unwrap_or_default();
        self.hub
            .list_bots()
            .unwrap_or_default()
            .into_iter()
            .map(|b| BotCard {
                about: if b.title.trim().is_empty() { crew_port::short(&b.instructions, 160) } else { b.title.clone() },
                archived: archived.contains(&b.bot_id),
                is_chief: chief.as_ref() == Some(&b.bot_id),
                review: reviewed.contains(&b.bot_id),
                id: b.bot_id,
                name: b.name,
            })
            .collect()
    }

    fn teams(&self) -> Result<Vec<TeamCard>, String> {
        let teams = self.hub.list_teams().map_err(|e| e.to_string())?;
        Ok(teams.into_iter().map(|t| TeamCard { id: t.team_id, name: t.name, lead: t.chief_bot_id, members: t.members }).collect())
    }
}

impl TeamAdminPort for HostCrew {
    fn settings(&self, bot_id: &str) -> Option<BotSettings> {
        let b = self.hub.get_bot(bot_id).ok()?;
        Some(BotSettings {
            name: b.name,
            title: b.title,
            instructions: b.instructions,
            engine_id: b.engine_id,
            model: b.model,
            approval_mode: b.approval_mode,
            team_id: b.team_id,
            archived: self.archived().iter().any(|a| a == bot_id),
        })
    }

    fn create(&self, s: &BotSettings) -> Result<String, String> {
        let bots = self.hub.list_bots().map_err(|e| e.to_string())?;
        let base: String = s.name.to_lowercase().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
        let base = base.trim_matches('-');
        let base = if base.is_empty() { "bot" } else { base };
        // Never the id of a bot that is there: that would change it.
        let id = std::iter::once(base.to_string())
            .chain((2..).map(|n| format!("{base}-{n}")))
            .find(|id| !bots.iter().any(|b| b.bot_id == *id))
            .unwrap_or_else(|| Uuid::new_v4().to_string());
        let blank: BotProfile = serde_json::from_value(serde_json::json!({
            "bot_id": id, "name": s.name, "title": "", "instructions": "", "default_slot_id": null, "color": "teal",
            "source": "v2", "v2_customized": true, "updated_at": chrono::Utc::now(),
        }))
        .map_err(|e| e.to_string())?;
        self.write(blank, s)?;
        Ok(id)
    }

    fn save(&self, bot_id: &str, s: &BotSettings) -> Result<(), String> {
        let now = self.hub.get_bot(bot_id).map_err(|e| e.to_string())?;
        self.write(now, s)
    }

    fn delete_bot(&self, bot_id: &str) -> Result<(), String> {
        let deleted = self.hub.delete_bot(bot_id).map_err(|e| e.to_string())?;
        if !deleted {
            return Err("Bot not found.".into());
        }
        let _ = self.set_archived(bot_id, false);
        let mut chief = self.chief_bot_id.lock().unwrap();
        if chief.as_deref() == Some(bot_id) {
            *chief = None;
            let _ = self.ledger.lock().unwrap().set_setting("chief_bot_id", "");
        }
        Ok(())
    }

    fn delete_team(&self, team_id: &str) -> Result<(), String> {
        self.hub.delete_team(team_id).map_err(|e| e.to_string())?;
        Ok(())
    }

    fn knows_engine(&self, engine_id: &str) -> bool {
        self.engines.describe_engine(engine_id, &[]).is_ok()
    }

    fn default_engine(&self) -> String {
        "ollama".into()
    }
}

impl HostCrew {
    /// Folders, tools and the rest of the profile stay as they are.
    fn write(&self, mut b: BotProfile, s: &BotSettings) -> Result<(), String> {
        b.name = s.name.clone();
        b.title = s.title.clone();
        b.instructions = s.instructions.clone();
        b.engine_id = s.engine_id.clone();
        b.model = s.model.clone();
        b.approval_mode = s.approval_mode.clone();
        // An empty team takes the bot out of its team.
        b.team_id = Some(s.team_id.clone().unwrap_or_default());
        b.v2_customized = true;
        let id = b.bot_id.clone();
        self.hub.upsert_bot(b).map_err(|e| e.to_string())?;
        self.set_archived(&id, s.archived)
    }
}

/// Chats, and which of them work now.
pub struct HostDesk {
    pub(crate) hub: Arc<SqliteChatHub>,
    pub(crate) bus: EventBus,
    /// Turn to chat and bot, as the events say.
    pub(crate) working: Mutex<HashMap<Uuid, (Uuid, String)>>,
    /// Knows it at once, before an event is heard. Weak: it reaches back here.
    pub(crate) runner: OnceLock<Weak<TurnRunner>>,
}

impl HostDesk {
    fn runner(&self) -> Option<Arc<TurnRunner>> {
        self.runner.get().and_then(Weak::upgrade)
    }

    fn changed(&self, thread_id: Uuid, bot_id: &str) {
        let payload = json!({ "thread_id": thread_id, "bot_id": bot_id });
        self.bus.publish(FoundationEvent { topic: "thread.changed".into(), source_brick: "team".into(), payload });
    }
}

impl ChatDeskPort for HostDesk {
    fn open_chat(&self, bot_id: &str, title: &str) -> Result<Uuid, String> {
        let chat = self.hub.create_thread(bot_id, title.into()).map_err(|e| e.to_string())?;
        self.changed(chat.thread_id, bot_id);
        Ok(chat.thread_id)
    }

    fn main_chat(&self, bot_id: &str) -> Result<Uuid, String> {
        self.hub.ensure_default_thread(bot_id).map(|t| t.thread_id).map_err(|e| e.to_string())
    }

    fn note(&self, thread_id: Uuid, text: &str, detail: &Value) {
        let detail = (!detail.is_null()).then(|| detail.clone());
        let line = NewMessage { role: "note".into(), sender: "Catbot".into(), content: text.into(), detail, ..NewMessage::default() };
        if let (Ok(_), Ok(chat)) = (self.hub.add_message(thread_id, &line), self.hub.get_thread(thread_id)) {
            self.changed(thread_id, &chat.bot_id);
        }
    }

    fn exists(&self, thread_id: Uuid) -> bool {
        self.hub.get_thread(thread_id).is_ok_and(|t| !t.archived)
    }

    fn busy(&self, thread_id: Uuid) -> bool {
        self.working.lock().unwrap().values().any(|(t, _)| *t == thread_id) || self.runner().is_some_and(|r| r.busy(thread_id))
    }

    fn bot_busy(&self, bot_id: &str) -> bool {
        self.working.lock().unwrap().values().any(|(_, b)| b == bot_id) || self.runner().is_some_and(|r| r.bot_busy(bot_id))
    }

    fn archive(&self, thread_id: Uuid) {
        let patch = ThreadPatch { archived: Some(true), ..ThreadPatch::default() };
        if let Ok(chat) = self.hub.patch_thread(thread_id, &patch) {
            self.changed(thread_id, &chat.bot_id);
        }
    }
}

/// Words for a turn that runs. They never wait as a new message: the hand-off says so itself.
pub struct HostSteer(pub Arc<TurnRunner>);

#[async_trait]
impl SteerPort for HostSteer {
    async fn steer(&self, turn_id: Uuid, text: &str) -> bool {
        self.0.steer_running(turn_id, text).await.unwrap_or(false)
    }
}

pub struct HostEvents(pub(crate) EventBus);

impl EventPort for HostEvents {
    fn publish(&self, topic: &str, payload: Value) {
        self.0.publish(FoundationEvent { topic: topic.into(), source_brick: "team".into(), payload });
    }
}
