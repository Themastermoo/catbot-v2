//! Typed cross-bot coordination contracts (`team.envelope/v1`, `team.blackboard/v1`).
//!
//! Replaces prose `@Name` / `DONE` parsing with structured envelopes and scoped shared plans.

use serde::{Deserialize, Serialize};
use thiserror::Error;
use uuid::Uuid;

mod handoff;
pub use handoff::*;

pub const ENVELOPE_CONTRACT: &str = "team.envelope/v1";
pub const BLACKBOARD_CONTRACT: &str = "team.blackboard/v1";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AgentEnvelope {
    Delegate {
        task_id: Uuid,
        from_bot: String,
        to_bot: String,
        goal: String,
        context_slice: serde_json::Value,
        max_steps: Option<u32>,
    },
    Consult {
        request_id: Uuid,
        from_bot: String,
        to_bot: String,
        question: String,
    },
    PublishArtifact {
        task_id: Uuid,
        from_bot: String,
        asset_id: Uuid,
        summary: String,
    },
    SignalComplete {
        task_id: Uuid,
        from_bot: String,
        summary: String,
        output: serde_json::Value,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoomPlanRevision {
    pub room_id: String,
    pub revision: u32,
    pub author_bot: String,
    pub markdown: String,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum TeamPortError {
    #[error("bot '{0}' cannot delegate to itself")]
    SelfDelegation(String),
    #[error("envelope goal or question cannot be empty")]
    EmptyPayload,
    #[error("'{0}' already has too much work waiting. Try again when some of it is done")]
    ConcurrencyCapReached(String),
    #[error("couldn't save it: {0}")]
    Store(String),
}

impl AgentEnvelope {
    pub fn validate(&self) -> Result<(), TeamPortError> {
        match self {
            AgentEnvelope::Delegate {
                from_bot,
                to_bot,
                goal,
                ..
            } => {
                if from_bot == to_bot {
                    return Err(TeamPortError::SelfDelegation(from_bot.clone()));
                }
                if goal.trim().is_empty() {
                    return Err(TeamPortError::EmptyPayload);
                }
            }
            AgentEnvelope::Consult {
                from_bot,
                to_bot,
                question,
                ..
            } => {
                if from_bot == to_bot {
                    return Err(TeamPortError::SelfDelegation(from_bot.clone()));
                }
                if question.trim().is_empty() {
                    return Err(TeamPortError::EmptyPayload);
                }
            }
            AgentEnvelope::PublishArtifact { summary, .. }
            | AgentEnvelope::SignalComplete { summary, .. } => {
                if summary.trim().is_empty() {
                    return Err(TeamPortError::EmptyPayload);
                }
            }
        }
        Ok(())
    }
}

pub trait TeamBusPort: Send + Sync {
    fn dispatch(&self, envelope: AgentEnvelope) -> Result<(), TeamPortError>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_self_delegation_and_roundtrips_json() {
        let bad = AgentEnvelope::Delegate {
            task_id: Uuid::new_v4(),
            from_bot: "palette".into(),
            to_bot: "palette".into(),
            goal: "paint".into(),
            context_slice: serde_json::json!({}),
            max_steps: Some(4),
        };
        assert_eq!(bad.validate(), Err(TeamPortError::SelfDelegation("palette".into())));

        let good = AgentEnvelope::Delegate {
            task_id: Uuid::new_v4(),
            from_bot: "palette".into(),
            to_bot: "studio-producer".into(),
            goal: "Create concept art workflow".into(),
            context_slice: serde_json::json!({"style": "bioluminescent"}),
            max_steps: Some(4),
        };
        assert!(good.validate().is_ok());
        let json = serde_json::to_string(&good).unwrap();
        let parsed: AgentEnvelope = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed, good);
    }
}
