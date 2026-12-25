//! `engine.turn/v1` on Codex's app-server.
//!
//! Codex runs as `codex app-server`, JSON-RPC on its input and output. The bots' chats are kept in
//! a Codex home of Catbot's own, with the person's sign-in linked in, so both stay signed in and
//! the person's Codex history stays their own. On a ChatGPT plan Catbot signs in to
//! ([`Plan`]), the plan's token is the only sign-in it sees.

mod account;
mod hear;
mod home;
mod plan;
mod serve;
mod turn;

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use engine_bridge::Helper;
use engine_kit::{Homes, until_cancelled};
use engine_port::{EngineDriver, EngineFailure, EngineOutcome, EngineTurn, TurnLinks};
use serde::Serialize;

pub use account::{Account, PlanWindow, SignInPage, account, compact, models, plan_windows, sign_in};
pub use home::signed_in;
pub use plan::{CONSENT as PLAN_CONSENT, Plan, SIGN_IN as PLAN_SIGN_IN};

pub const CODEX: &str = "codex";
pub const CHATGPT: &str = "chatgpt";
/// What to do when Codex isn't signed in.
pub const SIGN_IN: &str = "Sign in with ChatGPT in Settings › AI, or run `codex login` on this computer.";

/// A model, with the thinking levels it takes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CodexModel {
    pub id: String,
    pub label: String,
    pub efforts: Vec<String>,
    pub default: bool,
}

pub struct CodexDriver {
    program: PathBuf,
    homes: Homes,
    helper: Option<Helper>,
    /// Set for the ChatGPT plan; else Codex's own sign-in.
    plan: Option<Arc<Plan>>,
}

impl CodexDriver {
    pub fn new(program: PathBuf, homes: Homes, helper: Option<Helper>) -> Self {
        Self { program, homes, helper, plan: None }
    }

    pub fn on_plan(program: PathBuf, homes: Homes, helper: Option<Helper>, plan: Arc<Plan>) -> Self {
        Self { program, homes, helper, plan: Some(plan) }
    }
}

#[async_trait]
impl EngineDriver for CodexDriver {
    fn engine_id(&self) -> &str {
        if self.plan.is_some() { CHATGPT } else { CODEX }
    }

    async fn run_turn(&self, turn: EngineTurn, links: TurnLinks) -> Result<EngineOutcome, EngineFailure> {
        let session = Mutex::new(None);
        let done = until_cancelled(&links.cancel, self.run(&turn, &links, &session)).await.unwrap_or_else(|| Err(EngineFailure::cancelled()));
        done.map_err(|failure| failure.with_session(session.lock().unwrap_or_else(|e| e.into_inner()).take()))
    }
}
