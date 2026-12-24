//! Shared inference contract (`infer.turn/v1`).
//!
//! Isolates callers (bots, Studio architects, visual critics) from whether inference runs
//! on a native local runtime (`llama-server`, `mistral.rs`), Ollama, or an optional cloud escalation.

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use thiserror::Error;

pub const CONTRACT: &str = "infer.turn/v1";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ModelTier {
    /// Always-warm small local model (0.5B-4B) for titles, summaries, routing.
    LocalUtility,
    /// Local vision-language model (4B-8B) for screen grounding and visual critique.
    LocalVision,
    /// Primary local reasoning/coding model (14B-32B+).
    LocalPrimary,
    /// Optional cloud escalation provider.
    CloudEscalation,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelSlot {
    pub id: String,
    pub model_name: String,
    pub tier: ModelTier,
    pub context_tokens: u32,
    pub vram_mb: u64,
    pub supports_vision: bool,
    pub supports_grammar: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum GrammarConstraint {
    None,
    JsonSchema(serde_json::Value),
    Gbnf(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Message {
    pub role: String,
    pub text: String,
    pub image_refs: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TurnRequest {
    pub slot_id: String,
    pub messages: Vec<Message>,
    pub grammar: GrammarConstraint,
    pub max_output_tokens: u32,
    /// Stable prefix key to preserve local KV-cache across turns.
    pub prefix_cache_key: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TokenUsage {
    pub prompt_tokens: u32,
    pub cached_prompt_tokens: u32,
    pub completion_tokens: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnResponse {
    pub text: String,
    pub usage: TokenUsage,
    pub finish_reason: String,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum InferError {
    #[error("unknown model slot: {0}")]
    UnknownSlot(String),
    #[error("prompt exceeds slot context budget ({used} > {limit})")]
    ContextOverflow { used: u32, limit: u32 },
    #[error("vision input not supported by slot '{0}'")]
    VisionUnsupported(String),
    #[error("backend unavailable: {0}")]
    BackendUnavailable(String),
}

#[async_trait]
pub trait InferencePort: Send + Sync {
    async fn list_slots(&self) -> Result<Vec<ModelSlot>, InferError>;
    async fn run_turn(&self, req: TurnRequest) -> Result<TurnResponse, InferError>;
}

#[cfg(test)]
mod tests {
    use super::*;

    struct MockInfer {
        slot: ModelSlot,
    }

    #[async_trait]
    impl InferencePort for MockInfer {
        async fn list_slots(&self) -> Result<Vec<ModelSlot>, InferError> {
            Ok(vec![self.slot.clone()])
        }

        async fn run_turn(&self, req: TurnRequest) -> Result<TurnResponse, InferError> {
            if req.slot_id != self.slot.id {
                return Err(InferError::UnknownSlot(req.slot_id));
            }
            if !self.slot.supports_vision && req.messages.iter().any(|m| !m.image_refs.is_empty()) {
                return Err(InferError::VisionUnsupported(self.slot.id.clone()));
            }
            Ok(TurnResponse {
                text: "{\"ok\":true}".into(),
                usage: TokenUsage {
                    prompt_tokens: 120,
                    cached_prompt_tokens: 96,
                    completion_tokens: 8,
                },
                finish_reason: "stop".into(),
            })
        }
    }

    #[test]
    fn mock_inference_enforces_vision_capability() {
        let slot = ModelSlot {
            id: "local-coder".into(),
            model_name: "qwen3-14b".into(),
            tier: ModelTier::LocalPrimary,
            context_tokens: 32768,
            vram_mb: 11200,
            supports_vision: false,
            supports_grammar: true,
        };
        let infer = MockInfer { slot };
        let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
        let err = rt
            .block_on(infer.run_turn(TurnRequest {
                slot_id: "local-coder".into(),
                messages: vec![Message {
                    role: "user".into(),
                    text: "look".into(),
                    image_refs: vec!["asset-1".into()],
                }],
                grammar: GrammarConstraint::None,
                max_output_tokens: 128,
                prefix_cache_key: Some("thread-1".into()),
            }))
            .unwrap_err();
        assert_eq!(err, InferError::VisionUnsupported("local-coder".into()));
    }
}
