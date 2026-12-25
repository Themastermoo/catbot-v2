//! The driver for an AI, built for one turn with what this computer has now.

use engine_acp::{AcpDriver, Agent};
use engine_api::{ApiDriver, ApiEngine, ApiKind, Patience};
use engine_bridge::Helper;
use engine_claude::ClaudeDriver;
use engine_codex::CodexDriver;
use engine_pi::PiDriver;
use engine_port::{EngineDriver, EngineFailure, FailureKind};

use crate::catalogue::StaticEngine;
use crate::{EngineGroup, EngineHub, EngineProtocol};

impl EngineHub {
    pub(crate) fn driver(&self, e: &StaticEngine, patience: Patience) -> Result<Box<dyn EngineDriver>, EngineFailure> {
        if let Some(kind) = api_kind(e.protocol) {
            return Ok(Box::new(ApiDriver::new(self.api_engine(e, kind, patience)?)));
        }
        let homes = self.parts.homes.clone();
        let helper = self.parts.helper.clone().or_else(Helper::here);
        let missing = || EngineFailure::new(FailureKind::NotInstalled, format!("{} isn't installed. Install it in Settings › AI.", e.name));
        if e.protocol == EngineProtocol::ClaudeCli {
            let program = engine_claude::locate(&homes).ok_or_else(missing)?;
            return Ok(Box::new(ClaudeDriver::new(program, homes, helper)));
        }
        let program = self.program_of(e).ok_or_else(missing)?;
        Ok(match e.protocol {
            EngineProtocol::CodexCli if e.id == engine_codex::CHATGPT => Box::new(CodexDriver::on_plan(program, homes, helper, self.parts.plan.clone())),
            EngineProtocol::CodexCli => Box::new(CodexDriver::new(program, homes, helper)),
            EngineProtocol::PiRpc => Box::new(PiDriver::new(program, homes, helper)),
            _ => Box::new(AcpDriver::new(self.agent(e).ok_or_else(missing)?, helper)),
        })
    }

    pub(crate) fn agent(&self, e: &StaticEngine) -> Option<Agent> {
        let program = self.program_of(e)?;
        Some(Agent { profile: engine_acp::profile(e.id)?, name: e.name.into(), program, homes: self.parts.homes.clone(), sign_in: e.sign_in_hint.into() })
    }

    pub(crate) fn api_engine(&self, e: &StaticEngine, kind: ApiKind, patience: Patience) -> Result<ApiEngine, EngineFailure> {
        let key = self.key_of(e);
        if e.needs_key && key.is_none() {
            return Err(EngineFailure::new(FailureKind::NotSignedIn, format!("{} has no key yet. Add one in Settings › AI.", e.name)));
        }
        Ok(ApiEngine { id: e.id.into(), name: e.name.into(), kind, url: self.effective_base_url(e), key, local: e.group == EngineGroup::Local, patience })
    }
}

pub(crate) fn api_kind(protocol: EngineProtocol) -> Option<ApiKind> {
    match protocol {
        EngineProtocol::AnthropicApi => Some(ApiKind::Anthropic),
        EngineProtocol::OpenAiCompatApi | EngineProtocol::LmStudioApi => Some(ApiKind::OpenAi),
        EngineProtocol::OllamaNative => Some(ApiKind::Ollama),
        _ => None,
    }
}
