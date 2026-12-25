//! `engine.turn/v1` on agent programs over the Agent Client Protocol (ACP).
//!
//! The program runs in the bot's folder for one turn and talks JSON-RPC on its input and output.
//! It signs in with its own account and uses its own tools. Catbot shows its steps, puts its
//! permission questions to the person, and serves its file requests inside the bot's folders only.

mod grok;
mod hear;
mod lists;
mod profiles;
mod serve;
mod sign_in;
mod talk;
mod turn;

use std::path::PathBuf;
use std::sync::Mutex;

use async_trait::async_trait;
use engine_bridge::Helper;
use engine_kit::{Homes, until_cancelled};
use engine_port::{EngineDriver, EngineFailure, EngineOutcome, EngineTurn, TurnLinks};

pub use lists::{AgentModels, ThoughtLevels, ask_models, forget_lists, known_levels, known_models};
pub use profiles::{Profile, antigravity_acp, profile};
pub use sign_in::{SignInPage, sign_in};

/// One agent program on this computer.
#[derive(Clone)]
pub struct Agent {
    pub profile: &'static Profile,
    /// Its name for the person.
    pub name: String,
    pub program: PathBuf,
    pub homes: Homes,
    /// How to sign it in, for the words of a failure.
    pub sign_in: String,
}

pub struct AcpDriver {
    agent: Agent,
    helper: Option<Helper>,
}

impl AcpDriver {
    pub fn new(agent: Agent, helper: Option<Helper>) -> Self {
        Self { agent, helper }
    }
}

#[async_trait]
impl EngineDriver for AcpDriver {
    fn engine_id(&self) -> &str {
        self.agent.profile.id
    }

    async fn run_turn(&self, turn: EngineTurn, links: TurnLinks) -> Result<EngineOutcome, EngineFailure> {
        let session = Mutex::new(None);
        let work = turn::run(&self.agent, self.helper.as_ref(), &turn, &links, &session);
        let done = until_cancelled(&links.cancel, work).await.unwrap_or_else(|| Err(EngineFailure::cancelled()));
        done.map_err(|failure| failure.with_session(session.lock().unwrap_or_else(|e| e.into_inner()).take()))
    }
}
