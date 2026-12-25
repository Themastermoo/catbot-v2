//! Running a turn while the host watches it. For now over the older drivers, in one piece.

use engine_port::{EngineFailure, EngineMessage, EngineOutcome, EngineToolCall, EngineTurn, EngineUsage, FailureKind, TurnLinks};
use turn_port::TurnEvent;

use crate::{ChatTurnMessage, EngineError, EngineHub, EngineTurnRequest, FallbackEntry, ToolSpec};

/// A finished turn, and who answered.
#[derive(Debug, Clone, PartialEq)]
pub struct HubOutcome {
    pub engine_id: String,
    pub engine_name: String,
    /// A fallback answered.
    pub switched: bool,
    pub outcome: EngineOutcome,
}

impl EngineHub {
    pub async fn run_turn_streaming(&self, engine_id: &str, turn: EngineTurn, fallbacks: &[FallbackEntry], links: TurnLinks) -> Result<HubOutcome, EngineFailure> {
        let messages = turn.messages.iter().map(|m| match m {
            EngineMessage::User { text } => ChatTurnMessage { role: "user".into(), content: text.clone() },
            EngineMessage::Assistant { text, .. } => ChatTurnMessage { role: "assistant".into(), content: text.clone() },
            EngineMessage::ToolResult { name, text, .. } => ChatTurnMessage { role: "user".into(), content: format!("Tool {name} answered:\n{text}") },
        });
        let req = EngineTurnRequest {
            engine_id: engine_id.into(),
            model: Some(turn.model.clone()),
            effort: turn.effort.clone(),
            approval_mode: turn.mode.as_str().into(),
            system_prompt: turn.instructions.clone(),
            messages: messages.collect(),
            tools: turn.tools.iter().map(|t| ToolSpec { name: t.name.clone(), description: t.description.clone(), parameters: t.parameters.clone() }).collect(),
            workspace_dir: turn.folders.workspace.clone(),
            max_tokens: turn.max_tokens.unwrap_or(4096),
            ollama_num_ctx: turn.max_context.unwrap_or(16_384),
        };
        let done = self.run_turn_with_fallbacks(req, fallbacks, links.cancel.clone()).await.map_err(|e| {
            let kind = match &e {
                EngineError::Cancelled => FailureKind::Cancelled,
                EngineError::NotInstalled { .. } => FailureKind::NotInstalled,
                EngineError::NotSignedIn { .. } => FailureKind::NotSignedIn,
                EngineError::RateLimited { .. } => FailureKind::Limit,
                EngineError::Unavailable { .. } => FailureKind::Unavailable,
                _ => FailureKind::Failed,
            };
            EngineFailure::new(kind, e.to_string())
        })?;
        if let Some(why) = &done.fallback_reason {
            links.observer.on_event(TurnEvent::Notice { text: format!("{} is answering ({why}).", done.used_engine_name) });
        }
        if !done.text.is_empty() {
            links.observer.on_event(TurnEvent::Text { delta: done.text.clone() });
        }
        Ok(HubOutcome {
            switched: done.fallback_reason.is_some(),
            engine_id: done.used_engine_id,
            engine_name: done.used_engine_name,
            outcome: EngineOutcome {
                text: done.text,
                tool_calls: done.tool_calls.into_iter().map(|c| EngineToolCall { id: c.id, name: c.name, arguments: c.arguments }).collect(),
                usage: EngineUsage {
                    prompt_tokens: done.usage.prompt_tokens,
                    cached_prompt_tokens: done.usage.cached_prompt_tokens,
                    completion_tokens: done.usage.completion_tokens,
                    estimated: false,
                },
                model: done.used_model,
                ..EngineOutcome::default()
            },
        })
    }
}
