//! What a turn needs from outside chat. The host joins these to the bricks that have them.

use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use engine_port::{EngineFailure, EngineOutcome, EngineTurn, Folders, ToolsDoor, TurnLinks};
use serde_json::Value;
use turn_port::ToolContext;
use uuid::Uuid;

use crate::{BotProfile, FallbackEntry};

/// What chat has to know about an AI to run it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EngineTraits {
    pub name: String,
    /// It runs on this computer.
    pub local: bool,
    /// An account program: it runs the whole turn itself and reaches Catbot's tools by the door.
    pub runs_tools_itself: bool,
    /// It can be asked something with no tools and no files in reach.
    pub answers_bare: bool,
    /// It has its own `/compact` for the conversation it keeps.
    pub compacts_itself: bool,
    /// How many tokens it holds, where that is known.
    pub window: Option<u32>,
    /// The model for names and summaries, where the bot's own would be a waste.
    pub small_model: Option<String>,
}

/// Who answered, after any fallback.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct EngineAnswer {
    pub engine_id: String,
    pub engine_name: String,
    pub outcome: EngineOutcome,
}

/// Picks and runs an AI (`engine.turn/v1`, with the bot's fallbacks).
#[async_trait]
pub trait ChatEngine: Send + Sync {
    fn traits(&self, engine_id: &str) -> EngineTraits;
    async fn run(&self, engine_id: &str, turn: EngineTurn, fallbacks: &[FallbackEntry], links: TurnLinks) -> Result<EngineAnswer, EngineFailure>;
}

/// A file from the Asset Bus.
#[derive(Debug, Clone)]
pub struct AssetFile {
    pub name: String,
    pub mime: String,
    pub bytes: u64,
    /// Where a bot can read it.
    pub path: PathBuf,
}

/// A turn's key to the tools door. Dropping it ends the key.
pub trait OpenDoor: Send + Sync {
    fn door(&self) -> ToolsDoor;
    /// Files that tools made since the last time this was asked.
    fn take_assets(&self) -> Vec<Uuid>;
}

/// The rest of what a turn needs from the host.
pub trait ChatHost: Send + Sync {
    /// Tells the pages. It must not wait or call back into chat.
    fn publish(&self, topic: &str, payload: Value);
    /// What a bot is told besides its own instructions: its memory, its projects, its team.
    /// `whole`: the AI takes its instructions once, so a full map costs little.
    fn instructions(&self, bot: &BotProfile, ctx: &ToolContext, whole: bool) -> String;
    fn folders(&self, bot: &BotProfile, ctx: &ToolContext) -> Folders;
    fn asset(&self, asset_id: Uuid) -> Option<AssetFile>;
    fn open_door(&self, ctx: &ToolContext) -> Option<Arc<dyn OpenDoor>>;
    /// The words the bot reads in place of a message, when it runs a skill (`/name request`).
    fn command(&self, bot_id: &str, text: &str) -> Option<String>;
    /// The turn is over: its open questions close and what was allowed for it ends.
    fn turn_ended(&self, turn_id: Uuid);
}
