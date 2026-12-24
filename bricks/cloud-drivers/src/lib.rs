//! Optional Cloud Escalation & Auto-Return Router (`infer.turn/v1`).
//!
//! Wraps a primary local `InferencePort` with ordered fallback/cloud providers.
//! When the primary hits a rate limit or transient outage, turns fall back cleanly;
//! once the primary cooldown expires, conversations automatically return to the primary
//! model (`REQ-CORE-014`).
//!
//! Concrete cloud adapters (Anthropic, OpenAI, Gemini, Grok) live in [`http_driver`] and are
//! re-exported at the crate root.

pub mod http_driver;

pub use http_driver::{
    ANTHROPIC_VERSION, CloudConfigError, CloudProviderConfig, CloudProviderKind, HttpCloudDriver,
    SecretGetter, build_request_body, map_http_failure, parse_response, retry_after_hint,
};

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use infer_port::{InferError, InferencePort, ModelSlot, TurnRequest, TurnResponse};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CooldownRecord {
    pub slot_id: String,
    pub retry_after: DateTime<Utc>,
    pub reason: String,
}

/// Composes a primary (local-first) `InferencePort` with an optional escalation/fallback port.
pub struct EscalatingInferRouter {
    primary: Arc<dyn InferencePort>,
    fallback: Option<(String, Arc<dyn InferencePort>)>,
    cooldowns: Mutex<HashMap<String, CooldownRecord>>,
    default_cooldown_secs: i64,
}

impl EscalatingInferRouter {
    pub fn new(
        primary: Arc<dyn InferencePort>,
        fallback: Option<(String, Arc<dyn InferencePort>)>,
        default_cooldown_secs: i64,
    ) -> Self {
        Self {
            primary,
            fallback,
            cooldowns: Mutex::new(HashMap::new()),
            default_cooldown_secs: default_cooldown_secs.max(1),
        }
    }

    pub fn mark_limited(&self, slot_id: &str, retry_after: DateTime<Utc>, reason: impl Into<String>) {
        self.cooldowns.lock().unwrap().insert(
            slot_id.to_string(),
            CooldownRecord {
                slot_id: slot_id.to_string(),
                retry_after,
                reason: reason.into(),
            },
        );
    }

    /// Returns true if `slot_id` is still in cooldown; auto-clears expired cooldowns for primary return.
    pub fn is_in_cooldown(&self, slot_id: &str, now: DateTime<Utc>) -> bool {
        let mut map = self.cooldowns.lock().unwrap();
        if let Some(rec) = map.get(slot_id) {
            if now < rec.retry_after {
                return true;
            }
            map.remove(slot_id);
        }
        false
    }

    pub fn active_cooldowns(&self) -> Vec<CooldownRecord> {
        let now = Utc::now();
        let mut map = self.cooldowns.lock().unwrap();
        map.retain(|_, v| now < v.retry_after);
        map.values().cloned().collect()
    }
}

#[async_trait]
impl InferencePort for EscalatingInferRouter {
    async fn list_slots(&self) -> Result<Vec<ModelSlot>, InferError> {
        let mut slots = self.primary.list_slots().await?;
        if let Some((_, ref fb)) = self.fallback
            && let Ok(extra) = fb.list_slots().await
        {
            slots.extend(extra);
        }
        Ok(slots)
    }

    async fn run_turn(&self, req: TurnRequest) -> Result<TurnResponse, InferError> {
        let now = Utc::now();
        let primary_cooled = self.is_in_cooldown(&req.slot_id, now);

        if !primary_cooled {
            match self.primary.run_turn(req.clone()).await {
                Ok(resp) => return Ok(resp),
                Err(InferError::BackendUnavailable(reason)) => {
                    // Honour a provider `Retry-After` hint when the adapter surfaced one.
                    let secs = retry_after_hint(&reason).unwrap_or(self.default_cooldown_secs);
                    self.mark_limited(&req.slot_id, now + Duration::seconds(secs), reason);
                }
                Err(other) => return Err(other),
            }
        }

        if let Some((ref fb_slot, ref fb_port)) = self.fallback {
            let mut fb_req = req;
            fb_req.slot_id = fb_slot.clone();
            return fb_port.run_turn(fb_req).await;
        }

        Err(InferError::BackendUnavailable(
            "primary model unavailable and no fallback configured".into(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use infer_port::{GrammarConstraint, Message, ModelTier, TokenUsage};
    use std::sync::atomic::{AtomicBool, Ordering};

    struct ToggleProvider {
        slot_id: String,
        tier: ModelTier,
        available: AtomicBool,
        reply: String,
    }

    #[async_trait]
    impl InferencePort for ToggleProvider {
        async fn list_slots(&self) -> Result<Vec<ModelSlot>, InferError> {
            Ok(vec![ModelSlot {
                id: self.slot_id.clone(),
                model_name: self.slot_id.clone(),
                tier: self.tier,
                context_tokens: 16384,
                vram_mb: 0,
                supports_vision: false,
                supports_grammar: true,
            }])
        }
        async fn run_turn(&self, _req: TurnRequest) -> Result<TurnResponse, InferError> {
            if !self.available.load(Ordering::SeqCst) {
                return Err(InferError::BackendUnavailable("rate limited".into()));
            }
            Ok(TurnResponse {
                text: self.reply.clone(),
                usage: TokenUsage {
                    prompt_tokens: 10,
                    cached_prompt_tokens: 0,
                    completion_tokens: 4,
                },
                finish_reason: "stop".into(),
            })
        }
    }

    #[tokio::test]
    async fn falls_back_on_outage_and_auto_returns_to_primary_after_cooldown() {
        let primary = Arc::new(ToggleProvider {
            slot_id: "local-qwen".into(),
            tier: ModelTier::LocalPrimary,
            available: AtomicBool::new(false),
            reply: "from-local".into(),
        });
        let cloud = Arc::new(ToggleProvider {
            slot_id: "cloud-claude".into(),
            tier: ModelTier::CloudEscalation,
            available: AtomicBool::new(true),
            reply: "from-cloud".into(),
        });

        let router = EscalatingInferRouter::new(
            primary.clone(),
            Some(("cloud-claude".into(), cloud)),
            60,
        );

        let make_req = || TurnRequest {
            slot_id: "local-qwen".into(),
            messages: vec![Message {
                role: "user".into(),
                text: "hi".into(),
                image_refs: vec![],
            }],
            grammar: GrammarConstraint::None,
            max_output_tokens: 32,
            prefix_cache_key: None,
        };

        // Primary unavailable -> routes to cloud fallback and sets cooldown.
        let r1 = router.run_turn(make_req()).await.unwrap();
        assert_eq!(r1.text, "from-cloud");
        assert_eq!(router.active_cooldowns().len(), 1);

        // Simulate cooldown expiry & primary recovery -> automatically returns to local primary!
        primary.available.store(true, Ordering::SeqCst);
        router.mark_limited("local-qwen", Utc::now() - Duration::seconds(1), "expired");
        let r2 = router.run_turn(make_req()).await.unwrap();
        assert_eq!(r2.text, "from-local");
        assert!(router.active_cooldowns().is_empty());
    }
}
