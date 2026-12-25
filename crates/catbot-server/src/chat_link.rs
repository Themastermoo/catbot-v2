//! Joins chat and the approval desk to the host: events, folders, files and the tools door.

use std::sync::{Arc, OnceLock, Weak};

use approval_desk::{ApprovalDesk, DeskEvents};
use asset_bus::AssetBusPort;
use catbot_foundation::{EventBus, FoundationEvent};
use chat_hub::BotProfile;
use chat_hub::links::{AssetFile, ChatHost, OpenDoor};
use connector_host::ConnectorHost;
use engine_port::ToolsDoor;
use serde_json::{Value, json};
use skills_runner::SkillLibrary;
use tool_shelf::{DoorPass, ReadPicture, ToolDoor};
use turn_port::{ApprovalAnswer, ApprovalAsk, ToolContext};
use uuid::Uuid;

use crate::bot_access::BotAccess;
use crate::team_desk::TeamDesk;

/// Where the door is served, after the home door's own address.
pub const DOOR_PATH: &str = "/mcp/v1/tools";

/// The largest picture that goes to an AI program.
const MOST_PICTURE: u64 = 5 * 1024 * 1024;

/// Reads the pictures that tools made, for programs that use the door.
pub fn pictures_for_the_door(assets: Arc<ConnectorHost>, access: Arc<BotAccess>) -> ReadPicture {
    Arc::new(move |id| {
        let record = assets.get(id).ok()?;
        let seen = matches!(record.mime_type.as_str(), "image/png" | "image/jpeg" | "image/webp" | "image/gif");
        let path = access.asset_folder(id).join(&record.filename);
        let small = std::fs::metadata(&path).is_ok_and(|m| m.is_file() && m.len() <= MOST_PICTURE);
        let bytes = (seen && small).then(|| std::fs::read(path).ok()).flatten()?;
        Some((record.mime_type, bytes))
    })
}

/// Questions as events.
pub struct DeskLink(pub EventBus);

impl DeskEvents for DeskLink {
    fn opened(&self, ask: &ApprovalAsk) {
        self.0.publish(FoundationEvent { topic: "ask.opened".into(), source_brick: "approval-desk".into(), payload: json!({ "ask": ask }) });
    }
    fn closed(&self, ask: &ApprovalAsk, answer: &ApprovalAnswer) {
        self.0.publish(FoundationEvent {
            topic: "ask.closed".into(),
            source_brick: "approval-desk".into(),
            payload: json!({ "ask_id": ask.ask_id, "answer": answer }),
        });
    }
}

pub struct ChatLink {
    pub bus: EventBus,
    pub access: Arc<BotAccess>,
    pub assets: Arc<ConnectorHost>,
    pub desk: Arc<ApprovalDesk>,
    pub door: Arc<ToolDoor>,
    pub skills: Arc<SkillLibrary>,
    /// Weak: the team holds the runner, which holds this.
    pub team: Weak<TeamDesk>,
    /// `http://127.0.0.1:<port>`, known once the home door listens.
    pub address: OnceLock<String>,
}

struct Pass {
    pass: DoorPass,
    url: String,
}

impl OpenDoor for Pass {
    fn door(&self) -> ToolsDoor {
        ToolsDoor { url: self.url.clone(), key: self.pass.key().into() }
    }
    fn take_assets(&self) -> Vec<Uuid> {
        self.pass.take_assets()
    }
}

impl ChatHost for ChatLink {
    fn publish(&self, topic: &str, payload: Value) {
        if topic == "turn.finished" && payload["ok"] == true {
            // For what already listens for a finished answer (triggers).
            let reply = json!({ "thread_id": payload["thread_id"], "bot_id": payload["bot_id"], "slot_id": payload["message"]["slot_id"] });
            self.bus.publish(FoundationEvent { topic: "chat.reply".into(), source_brick: "chat-hub".into(), payload: reply });
        }
        self.bus.publish(FoundationEvent { topic: topic.into(), source_brick: "chat-hub".into(), payload });
    }

    fn instructions(&self, bot: &BotProfile, _ctx: &ToolContext, whole: bool) -> String {
        let mut told = self.access.told(bot, whole);
        let chief = self.team.upgrade().and_then(|t| t.chief.as_ref().map(|c| c.note(&bot.bot_id))).unwrap_or_default();
        for more in [self.skills.instructions_for(&bot.bot_id), chief] {
            if !more.trim().is_empty() {
                told.push_str("\n\n");
                told.push_str(more.trim());
            }
        }
        told
    }

    fn command(&self, bot_id: &str, text: &str) -> Option<String> {
        self.skills.command(bot_id, text)
    }

    fn folders(&self, bot: &BotProfile, ctx: &ToolContext) -> engine_port::Folders {
        self.access.engine_folders(bot, ctx)
    }

    fn asset(&self, asset_id: Uuid) -> Option<AssetFile> {
        let record = self.assets.get(asset_id).ok()?;
        let path = self.access.asset_folder(asset_id).join(&record.filename);
        path.is_file().then_some(AssetFile { name: record.filename, mime: record.mime_type, bytes: record.size_bytes, path })
    }

    fn open_door(&self, ctx: &ToolContext) -> Option<Arc<dyn OpenDoor>> {
        let address = self.address.get()?;
        Some(Arc::new(Pass { pass: self.door.open(ctx.clone()), url: format!("{address}{DOOR_PATH}") }))
    }

    fn turn_ended(&self, turn_id: Uuid) {
        self.desk.end_turn(turn_id);
    }
}
