//! Local-Model-First Inference Engine (`infer.turn/v1`, `infer.utility/v1`).
//!
//! Manages local loopback inference backends (`llama-server`, Ollama, LM Studio) with:
//! - Explicit dual-GPU VRAM leasing via `gpu-lease` (RAII release on turn end/cancel).
//! - Deterministic conversation history cut cursors (`infer_kv_cursors`) preserving KV prefixes.
//! - Native JSON-schema and GBNF grammar enforcement for reliable local tool calling.
//! - Always-local utility tier (`infer.utility/v1`) that never leaks titles/summaries to cloud APIs.
//! - Zero `/api/create` model cloning: context sizes pass natively per request.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use chrono::Utc;
use gpu_lease::{GpuLeasePort, LeaseRequest};
use infer_port::{
    GrammarConstraint, InferError, InferencePort, Message, ModelSlot, ModelTier, TokenUsage,
    TurnRequest, TurnResponse,
};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sql_ledger::{SqlLedger, SqlMigration};
use thiserror::Error;
use uuid::Uuid;

pub const UTILITY_CONTRACT: &str = "infer.utility/v1";
pub const SQL_BLOCK_ID: &str = "infer";

pub fn migrations() -> Vec<SqlMigration> {
    vec![SqlMigration {
        block_id: SQL_BLOCK_ID.into(),
        revision: 1,
        description: "create infer_slots, infer_kv_cursors, and infer_usage_log tables".into(),
        sql: "CREATE TABLE IF NOT EXISTS infer_slots (
                  slot_id TEXT PRIMARY KEY,
                  model_name TEXT NOT NULL,
                  tier TEXT NOT NULL,
                  backend TEXT NOT NULL,
                  endpoint TEXT NOT NULL,
                  preferred_gpu_id TEXT,
                  context_tokens INTEGER NOT NULL,
                  vram_mb INTEGER NOT NULL,
                  supports_vision INTEGER NOT NULL DEFAULT 0,
                  supports_grammar INTEGER NOT NULL DEFAULT 1,
                  updated_at TEXT NOT NULL
              );
              CREATE TABLE IF NOT EXISTS infer_kv_cursors (
                  cache_key TEXT PRIMARY KEY,
                  cut_index INTEGER NOT NULL,
                  prefix_hash TEXT NOT NULL,
                  updated_at TEXT NOT NULL
              );
              CREATE TABLE IF NOT EXISTS infer_usage_log (
                  id INTEGER PRIMARY KEY AUTOINCREMENT,
                  slot_id TEXT NOT NULL,
                  prompt_tokens INTEGER NOT NULL,
                  cached_prompt_tokens INTEGER NOT NULL,
                  completion_tokens INTEGER NOT NULL,
                  recorded_at TEXT NOT NULL
              );"
            .into(),
    }]
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BackendKind {
    /// Native `llama.cpp` `llama-server` supporting `cache_prompt` and GBNF `grammar`.
    LlamaServer,
    /// Loopback Ollama server passing explicit `num_ctx` without `/api/create` cloning.
    Ollama,
    /// Loopback LM Studio OpenAI-compatible server.
    LmStudio,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalSlotConfig {
    pub slot: ModelSlot,
    pub backend: BackendKind,
    /// Must be a loopback URL (`http://127.0.0.1:...` or `http://localhost:...`).
    pub endpoint: String,
    pub preferred_gpu_id: Option<String>,
}

#[derive(Debug, Error)]
pub enum LocalInferError {
    #[error("ledger error: {0}")]
    Ledger(#[from] sql_ledger::LedgerError),
    #[error("sqlite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("local backend endpoint '{0}' must be loopback (127.0.0.1 or localhost)")]
    NonLoopbackEndpoint(String),
    #[error("Ollama isn't running on this computer. Catbot works without it. To use local models, install or start Ollama, then look again.")]
    NotRunning,
}

/// How long a program on this computer gets to take a connection. One that runs takes it in a
/// few milliseconds. Windows keeps trying a port that nobody listens on for two seconds.
const LISTENS_WITHIN: Duration = Duration::from_millis(300);

/// Whether something listens at this loopback address.
async fn listens(endpoint: &str) -> bool {
    let Ok(url) = reqwest::Url::parse(endpoint) else { return false };
    let port = url.port_or_known_default().unwrap_or(80);
    let v4 = tokio::net::TcpStream::connect(("127.0.0.1", port));
    let connected = async {
        if url.host_str() != Some("localhost") {
            return v4.await.is_ok();
        }
        // "localhost" can be either; asked together, so a dead one never uses up the other's time.
        let v6 = tokio::net::TcpStream::connect(("::1", port));
        tokio::pin!(v4, v6);
        tokio::select! {
            r = &mut v4 => r.is_ok() || v6.await.is_ok(),
            r = &mut v6 => r.is_ok() || v4.await.is_ok(),
        }
    };
    tokio::time::timeout(LISTENS_WITHIN, connected).await.unwrap_or(false)
}

struct LeaseGuard {
    broker: Arc<dyn GpuLeasePort>,
    lease_id: Uuid,
}

impl Drop for LeaseGuard {
    fn drop(&mut self) {
        let _ = self.broker.release(self.lease_id);
    }
}

/// Persistent dual-GPU local inference engine implementing `InferencePort`.
pub struct LocalInferEngine {
    ledger: Arc<Mutex<SqlLedger>>,
    gpu_broker: Arc<dyn GpuLeasePort>,
    slots: Mutex<BTreeMap<String, LocalSlotConfig>>,
    client: reqwest::Client,
}

impl LocalInferEngine {
    pub fn new(
        ledger: Arc<Mutex<SqlLedger>>,
        gpu_broker: Arc<dyn GpuLeasePort>,
    ) -> Result<Self, LocalInferError> {
        ledger.lock().unwrap().apply_migrations(&migrations())?;
        let client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .build()
            .expect("build loopback http client");

        let engine = Self {
            ledger,
            gpu_broker,
            slots: Mutex::new(BTreeMap::new()),
            client,
        };
        engine.reload_slots()?;
        Ok(engine)
    }

    pub fn register_slot(&self, cfg: LocalSlotConfig) -> Result<(), LocalInferError> {
        if !is_loopback_url(&cfg.endpoint) {
            return Err(LocalInferError::NonLoopbackEndpoint(cfg.endpoint));
        }
        let now = Utc::now().to_rfc3339();
        {
            let guard = self.ledger.lock().unwrap();
            guard.connection().execute(
                "INSERT OR REPLACE INTO infer_slots (
                     slot_id, model_name, tier, backend, endpoint, preferred_gpu_id,
                     context_tokens, vram_mb, supports_vision, supports_grammar, updated_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
                params![
                    cfg.slot.id,
                    cfg.slot.model_name,
                    tier_to_str(cfg.slot.tier),
                    backend_to_str(cfg.backend),
                    cfg.endpoint,
                    cfg.preferred_gpu_id,
                    cfg.slot.context_tokens,
                    cfg.slot.vram_mb as i64,
                    i64::from(cfg.slot.supports_vision),
                    i64::from(cfg.slot.supports_grammar),
                    now
                ],
            )?;
        }
        self.slots
            .lock()
            .unwrap()
            .insert(cfg.slot.id.clone(), cfg);
        Ok(())
    }

    pub fn reload_slots(&self) -> Result<(), LocalInferError> {
        let guard = self.ledger.lock().unwrap();
        let conn = guard.connection();
        let mut stmt = conn.prepare(
            "SELECT slot_id, model_name, tier, backend, endpoint, preferred_gpu_id,
                    context_tokens, vram_mb, supports_vision, supports_grammar
             FROM infer_slots",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(LocalSlotConfig {
                slot: ModelSlot {
                    id: r.get(0)?,
                    model_name: r.get(1)?,
                    tier: str_to_tier(&r.get::<_, String>(2)?),
                    context_tokens: r.get(6)?,
                    vram_mb: r.get::<_, i64>(7)?.max(0) as u64,
                    supports_vision: r.get::<_, i64>(8)? != 0,
                    supports_grammar: r.get::<_, i64>(9)? != 0,
                },
                backend: str_to_backend(&r.get::<_, String>(3)?),
                endpoint: r.get(4)?,
                preferred_gpu_id: r.get(5)?,
            })
        })?;
        let mut map = self.slots.lock().unwrap();
        map.clear();
        for r in rows {
            let cfg = r?;
            map.insert(cfg.slot.id.clone(), cfg);
        }
        Ok(())
    }

    pub fn registered_configs(&self) -> Vec<LocalSlotConfig> {
        self.slots.lock().unwrap().values().cloned().collect()
    }

    /// Probes a loopback Ollama server (`GET /api/tags`) and registers every installed model
    /// with dual-GPU hints and native `num_ctx` (never cloning models via `/api/create`).
    pub async fn discover_ollama_slots(
        &self,
        endpoint: &str,
    ) -> Result<Vec<LocalSlotConfig>, LocalInferError> {
        if !is_loopback_url(endpoint) {
            return Err(LocalInferError::NonLoopbackEndpoint(endpoint.to_string()));
        }
        if !listens(endpoint).await {
            return Err(LocalInferError::NotRunning);
        }
        let url = format!("{}/api/tags", endpoint.trim_end_matches('/'));
        let resp = self
            .client
            .get(&url)
            .timeout(Duration::from_secs(5))
            .send()
            .await
            .map_err(|_| LocalInferError::NotRunning)?;
        if !resp.status().is_success() {
            return Ok(Vec::new());
        }
        let body: Value = resp.json().await.unwrap_or(Value::Null);
        let Some(models) = body["models"].as_array() else {
            return Ok(Vec::new());
        };

        let mut registered = Vec::new();
        for m in models {
            let Some(name) = m["name"].as_str() else {
                continue;
            };
            let size_bytes = m["size"].as_u64().unwrap_or(4_000_000_000);
            let raw_mib = (size_bytes / (1024 * 1024)).max(512);
            // Cap lease reservation to fit hybrid GPU+RAM offload cleanly on 16 GB GPUs.
            let vram_mb = raw_mib.min(12288);
            let caps: Vec<&str> = m["capabilities"]
                .as_array()
                .map(|arr| arr.iter().filter_map(|v| v.as_str()).collect())
                .unwrap_or_default();
            let lower = name.to_ascii_lowercase();
            let supports_vision =
                caps.contains(&"vision") || lower.contains("-vl") || lower.contains("vision");
            let tier = if supports_vision {
                ModelTier::LocalVision
            } else if raw_mib <= 5600 {
                ModelTier::LocalUtility
            } else {
                ModelTier::LocalPrimary
            };
            let preferred_gpu_id = if vram_mb <= 6400 {
                Some("nvidia-0".into())
            } else {
                Some("amd-0".into())
            };
            let raw_ctx = m["details"]["context_length"].as_u64().unwrap_or(16384);
            let context_tokens = raw_ctx.clamp(4096, 32768) as u32;
            let slot_id = format!("ollama:{}", sanitize_slot_id(name));

            let cfg = LocalSlotConfig {
                slot: ModelSlot {
                    id: slot_id,
                    model_name: name.to_string(),
                    tier,
                    context_tokens,
                    vram_mb,
                    supports_vision,
                    supports_grammar: true,
                },
                backend: BackendKind::Ollama,
                endpoint: endpoint.trim_end_matches('/').to_string(),
                preferred_gpu_id,
            };
            self.register_slot(cfg.clone())?;
            registered.push(cfg);
        }
        Ok(registered)
    }

    /// Computes a deterministic history slice keeping prefix-cache boundaries stable across turns.
    ///
    /// Keeps `cut_index` fixed across consecutive turns until estimated prompt tokens exceed 80%
    /// of `budget_tokens`, then advances the cut in one clean jump (never sliding every turn).
    pub fn apply_deterministic_kv_cut<'a>(
        &self,
        cache_key: Option<&str>,
        messages: &'a [Message],
        budget_tokens: u32,
    ) -> &'a [Message] {
        if messages.is_empty() {
            return messages;
        }
        let stored_cut = cache_key
            .and_then(|k| {
                let guard = self.ledger.lock().unwrap();
                guard
                    .connection()
                    .query_row(
                        "SELECT cut_index FROM infer_kv_cursors WHERE cache_key = ?1",
                        params![k],
                        |r| r.get::<_, usize>(0),
                    )
                    .optional()
                    .ok()
                    .flatten()
            })
            .unwrap_or(0)
            .min(messages.len().saturating_sub(1));

        let high_water = ((budget_tokens as u64) * 80 / 100).max(512);
        let target_after_cut = ((budget_tokens as u64) * 50 / 100).max(256);

        let est = |slice: &[Message]| -> u64 {
            slice
                .iter()
                .map(|m| ((m.text.len() + m.role.len()) as u64 / 3).max(4))
                .sum()
        };

        let mut cut = stored_cut;
        if est(&messages[cut..]) > high_water {
            // Advance cut in one step until we sit comfortably under target_after_cut.
            while cut + 1 < messages.len() && est(&messages[cut..]) > target_after_cut {
                cut += 1;
            }
        }

        if let Some(k) = cache_key {
            let guard = self.ledger.lock().unwrap();
            let _ = guard.connection().execute(
                "INSERT OR REPLACE INTO infer_kv_cursors (cache_key, cut_index, prefix_hash, updated_at)
                 VALUES (?1, ?2, ?3, ?4)",
                params![
                    k,
                    cut as i64,
                    messages[cut].role,
                    Utc::now().to_rfc3339()
                ],
            );
        }

        &messages[cut..]
    }

    /// Runs a short local-only utility request (titles, summaries, compaction) on the warm utility tier.
    pub async fn run_utility(
        &self,
        prompt: &str,
        max_output_tokens: u32,
    ) -> Result<TurnResponse, InferError> {
        let utility_slot_id = self
            .slots
            .lock()
            .unwrap()
            .values()
            .find(|c| c.slot.tier == ModelTier::LocalUtility)
            .map(|c| c.slot.id.clone())
            .ok_or_else(|| {
                InferError::BackendUnavailable("no LocalUtility model slot configured".into())
            })?;

        self.run_turn(TurnRequest {
            slot_id: utility_slot_id,
            messages: vec![Message {
                role: "user".into(),
                text: prompt.to_string(),
                image_refs: vec![],
            }],
            grammar: GrammarConstraint::None,
            max_output_tokens,
            prefix_cache_key: None,
        })
        .await
    }

    fn record_usage(&self, slot_id: &str, usage: &TokenUsage) {
        let guard = self.ledger.lock().unwrap();
        let _ = guard.connection().execute(
            "INSERT INTO infer_usage_log
             (slot_id, prompt_tokens, cached_prompt_tokens, completion_tokens, recorded_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                slot_id,
                usage.prompt_tokens,
                usage.cached_prompt_tokens,
                usage.completion_tokens,
                Utc::now().to_rfc3339()
            ],
        );
    }
}

#[async_trait]
impl InferencePort for LocalInferEngine {
    async fn list_slots(&self) -> Result<Vec<ModelSlot>, InferError> {
        Ok(self
            .slots
            .lock()
            .unwrap()
            .values()
            .map(|c| c.slot.clone())
            .collect())
    }

    async fn run_turn(&self, req: TurnRequest) -> Result<TurnResponse, InferError> {
        let cfg = self
            .slots
            .lock()
            .unwrap()
            .get(&req.slot_id)
            .cloned()
            .ok_or_else(|| InferError::UnknownSlot(req.slot_id.clone()))?;

        if !cfg.slot.supports_vision && req.messages.iter().any(|m| !m.image_refs.is_empty()) {
            return Err(InferError::VisionUnsupported(cfg.slot.id.clone()));
        }

        // Acquire a VRAM lease when GPUs are registered in the broker; RAII releases on exit.
        let _lease_guard = if !self.gpu_broker.devices().is_empty() && cfg.slot.vram_mb > 0 {
            let grant = self
                .gpu_broker
                .acquire(LeaseRequest {
                    holder: format!("local-infer:{}", cfg.slot.id),
                    purpose: cfg.slot.model_name.clone(),
                    preferred_gpu_id: cfg.preferred_gpu_id.clone(),
                    vram_mb: cfg.slot.vram_mb,
                    exclusive: false,
                })
                .map_err(|e| InferError::BackendUnavailable(e.to_string()))?;
            Some(LeaseGuard {
                broker: Arc::clone(&self.gpu_broker),
                lease_id: grant.lease_id,
            })
        } else {
            None
        };

        let prompt_budget = cfg
            .slot
            .context_tokens
            .saturating_sub(req.max_output_tokens)
            .max(512);
        let sliced = self.apply_deterministic_kv_cut(
            req.prefix_cache_key.as_deref(),
            &req.messages,
            prompt_budget,
        );

        let (url, payload) = match cfg.backend {
            BackendKind::Ollama => (
                format!("{}/api/chat", cfg.endpoint.trim_end_matches('/')),
                build_ollama_chat_payload(&cfg, sliced, &req.grammar, req.max_output_tokens),
            ),
            BackendKind::LlamaServer | BackendKind::LmStudio => (
                format!("{}/v1/chat/completions", cfg.endpoint.trim_end_matches('/')),
                build_chat_payload(&cfg, sliced, &req.grammar, req.max_output_tokens),
            ),
        };

        let resp = self
            .client
            .post(&url)
            .json(&payload)
            .send()
            .await
            .map_err(|e| InferError::BackendUnavailable(e.to_string()))?;

        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(InferError::BackendUnavailable(format!(
                "HTTP {status}: {}",
                text.chars().take(240).collect::<String>()
            )));
        }

        let body: Value = resp
            .json()
            .await
            .map_err(|e| InferError::BackendUnavailable(e.to_string()))?;

        let (text, finish_reason, usage) = match cfg.backend {
            BackendKind::Ollama => {
                let text = body["message"]["content"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string();
                let finish_reason = body["done_reason"]
                    .as_str()
                    .unwrap_or("stop")
                    .to_string();
                let usage = TokenUsage {
                    prompt_tokens: body["prompt_eval_count"].as_u64().unwrap_or(0) as u32,
                    cached_prompt_tokens: 0,
                    completion_tokens: body["eval_count"].as_u64().unwrap_or(0) as u32,
                };
                (text, finish_reason, usage)
            }
            BackendKind::LlamaServer | BackendKind::LmStudio => {
                let text = body["choices"][0]["message"]["content"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string();
                let finish_reason = body["choices"][0]["finish_reason"]
                    .as_str()
                    .unwrap_or("stop")
                    .to_string();
                let usage = TokenUsage {
                    prompt_tokens: body["usage"]["prompt_tokens"].as_u64().unwrap_or(0) as u32,
                    cached_prompt_tokens: body["usage"]["prompt_tokens_details"]["cached_tokens"]
                        .as_u64()
                        .or_else(|| body["timings"]["cache_n"].as_u64())
                        .unwrap_or(0) as u32,
                    completion_tokens: body["usage"]["completion_tokens"].as_u64().unwrap_or(0)
                        as u32,
                };
                (text, finish_reason, usage)
            }
        };

        self.record_usage(&cfg.slot.id, &usage);

        Ok(TurnResponse {
            text,
            usage,
            finish_reason,
        })
    }
}

/// Builds a backend-aware JSON request with native grammar and KV-cache hints.
pub fn build_chat_payload(
    cfg: &LocalSlotConfig,
    messages: &[Message],
    grammar: &GrammarConstraint,
    max_output_tokens: u32,
) -> Value {
    let msgs: Vec<Value> = messages
        .iter()
        .map(|m| json!({ "role": m.role, "content": m.text }))
        .collect();

    let mut obj = serde_json::Map::new();
    obj.insert("model".into(), json!(cfg.slot.model_name));
    obj.insert("messages".into(), Value::Array(msgs));
    obj.insert("max_tokens".into(), json!(max_output_tokens));
    obj.insert("stream".into(), json!(false));

    match cfg.backend {
        BackendKind::LlamaServer => {
            obj.insert("cache_prompt".into(), json!(true));
            obj.insert("n_ctx".into(), json!(cfg.slot.context_tokens));
        }
        BackendKind::Ollama => {
            // Pass context window natively per request (no /api/create cloning).
            obj.insert("options".into(), json!({ "num_ctx": cfg.slot.context_tokens }));
        }
        BackendKind::LmStudio => {}
    }

    if cfg.slot.supports_grammar {
        match grammar {
            GrammarConstraint::None => {}
            GrammarConstraint::JsonSchema(schema) => {
                obj.insert(
                    "response_format".into(),
                    json!({
                        "type": "json_schema",
                        "json_schema": {
                            "name": "catbot_structured",
                            "strict": true,
                            "schema": schema
                        }
                    }),
                );
            }
            GrammarConstraint::Gbnf(gbnf) => {
                obj.insert("grammar".into(), json!(gbnf));
            }
        }
    }

    Value::Object(obj)
}

/// Builds a native Ollama `/api/chat` payload passing `options.num_ctx` and optional vision images
/// directly per request (eliminating Catbot V1's `/api/create` model cloning).
pub fn build_ollama_chat_payload(
    cfg: &LocalSlotConfig,
    messages: &[Message],
    grammar: &GrammarConstraint,
    max_output_tokens: u32,
) -> Value {
    let msgs: Vec<Value> = messages
        .iter()
        .map(|m| {
            let mut msg = serde_json::Map::new();
            msg.insert("role".into(), json!(m.role));
            msg.insert("content".into(), json!(m.text));
            if !m.image_refs.is_empty() {
                msg.insert("images".into(), json!(m.image_refs));
            }
            Value::Object(msg)
        })
        .collect();

    let mut obj = serde_json::Map::new();
    obj.insert("model".into(), json!(cfg.slot.model_name));
    obj.insert("messages".into(), Value::Array(msgs));
    obj.insert("stream".into(), json!(false));
    obj.insert(
        "options".into(),
        json!({
            "num_ctx": cfg.slot.context_tokens,
            "num_predict": max_output_tokens
        }),
    );

    if cfg.slot.supports_grammar
        && let GrammarConstraint::JsonSchema(schema) = grammar
    {
        obj.insert("format".into(), schema.clone());
    }

    Value::Object(obj)
}

fn sanitize_slot_id(model_name: &str) -> String {
    model_name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect()
}

fn is_loopback_url(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    lower.starts_with("http://127.0.0.1:")
        || lower.starts_with("http://localhost:")
        || lower == "http://127.0.0.1"
        || lower == "http://localhost"
}

fn tier_to_str(t: ModelTier) -> &'static str {
    match t {
        ModelTier::LocalUtility => "local_utility",
        ModelTier::LocalVision => "local_vision",
        ModelTier::LocalPrimary => "local_primary",
        ModelTier::CloudEscalation => "cloud_escalation",
    }
}

fn str_to_tier(s: &str) -> ModelTier {
    match s {
        "local_utility" => ModelTier::LocalUtility,
        "local_vision" => ModelTier::LocalVision,
        "cloud_escalation" => ModelTier::CloudEscalation,
        _ => ModelTier::LocalPrimary,
    }
}

fn backend_to_str(b: BackendKind) -> &'static str {
    match b {
        BackendKind::LlamaServer => "llama_server",
        BackendKind::Ollama => "ollama",
        BackendKind::LmStudio => "lm_studio",
    }
}

fn str_to_backend(s: &str) -> BackendKind {
    match s {
        "ollama" => BackendKind::Ollama,
        "lm_studio" => BackendKind::LmStudio,
        _ => BackendKind::LlamaServer,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{Json, Router, routing::post};
    use gpu_lease::{GpuDevice, GpuVendor, InMemoryGpuBroker};

    #[test]
    fn rejects_non_loopback_endpoints_and_keeps_kv_cut_stable() {
        let ledger = Arc::new(Mutex::new(SqlLedger::open_in_memory().unwrap()));
        let broker: Arc<dyn GpuLeasePort> = Arc::new(InMemoryGpuBroker::new(vec![]));
        let engine = LocalInferEngine::new(ledger, broker).unwrap();

        let remote_err = engine.register_slot(LocalSlotConfig {
            slot: ModelSlot {
                id: "bad".into(),
                model_name: "qwen3-4b".into(),
                tier: ModelTier::LocalUtility,
                context_tokens: 8192,
                vram_mb: 3000,
                supports_vision: false,
                supports_grammar: true,
            },
            backend: BackendKind::LlamaServer,
            endpoint: "https://api.example.com".into(),
            preferred_gpu_id: None,
        });
        assert!(matches!(
            remote_err,
            Err(LocalInferError::NonLoopbackEndpoint(_))
        ));

        // Deterministic KV cut stays at 0 across turns under high-water mark, then advances cleanly.
        let mut msgs = vec![
            Message {
                role: "system".into(),
                text: "You are a local bot.".into(),
                image_refs: vec![],
            },
            Message {
                role: "user".into(),
                text: "Step 1".into(),
                image_refs: vec![],
            },
        ];
        let s1 = engine.apply_deterministic_kv_cut(Some("thread-kv"), &msgs, 4096);
        assert_eq!(s1.len(), 2);

        msgs.push(Message {
            role: "assistant".into(),
            text: "Step 1 done".into(),
            image_refs: vec![],
        });
        let s2 = engine.apply_deterministic_kv_cut(Some("thread-kv"), &msgs, 4096);
        assert_eq!(s2.len(), 3);
    }

    #[tokio::test]
    async fn runs_real_loopback_llama_server_turn_with_grammar_and_releases_gpu_lease() {
        let captured = Arc::new(Mutex::new(Value::Null));
        let cap_clone = Arc::clone(&captured);

        let app = Router::new().route(
            "/v1/chat/completions",
            post(move |Json(body): Json<Value>| {
                let cap = Arc::clone(&cap_clone);
                async move {
                    *cap.lock().unwrap() = body;
                    Json(json!({
                        "choices": [{
                            "message": { "content": "{\"action\":\"ok\"}" },
                            "finish_reason": "stop"
                        }],
                        "usage": {
                            "prompt_tokens": 250,
                            "completion_tokens": 12,
                            "prompt_tokens_details": { "cached_tokens": 200 }
                        }
                    }))
                }
            }),
        );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let ledger = Arc::new(Mutex::new(SqlLedger::open_in_memory().unwrap()));
        let broker: Arc<dyn GpuLeasePort> = Arc::new(InMemoryGpuBroker::new(vec![
            GpuDevice {
                id: "amd-0".into(),
                vendor: GpuVendor::Amd,
                name: "AMD 16GB".into(),
                total_vram_mb: 16384,
                reserved_headroom_mb: 1638,
            },
            GpuDevice {
                id: "nvidia-0".into(),
                vendor: GpuVendor::Nvidia,
                name: "NVIDIA GPU".into(),
                total_vram_mb: 8192,
                reserved_headroom_mb: 819,
            },
        ]));

        let engine = LocalInferEngine::new(ledger, Arc::clone(&broker)).unwrap();
        engine
            .register_slot(LocalSlotConfig {
                slot: ModelSlot {
                    id: "primary-coder".into(),
                    model_name: "qwen3-14b-q4".into(),
                    tier: ModelTier::LocalPrimary,
                    context_tokens: 32768,
                    vram_mb: 10240,
                    supports_vision: false,
                    supports_grammar: true,
                },
                backend: BackendKind::LlamaServer,
                endpoint: format!("http://{addr}"),
                preferred_gpu_id: Some("amd-0".into()),
            })
            .unwrap();

        let resp = engine
            .run_turn(TurnRequest {
                slot_id: "primary-coder".into(),
                messages: vec![Message {
                    role: "user".into(),
                    text: "Emit JSON".into(),
                    image_refs: vec![],
                }],
                grammar: GrammarConstraint::JsonSchema(json!({"type": "object"})),
                max_output_tokens: 128,
                prefix_cache_key: Some("t-1".into()),
            })
            .await
            .unwrap();

        assert_eq!(resp.text, "{\"action\":\"ok\"}");
        assert_eq!(resp.usage.cached_prompt_tokens, 200);
        // GPU lease must be cleanly released via RAII after the turn completes.
        assert!(broker.active_leases().is_empty());

        let sent = captured.lock().unwrap().clone();
        assert_eq!(sent["cache_prompt"], json!(true));
        assert_eq!(sent["n_ctx"], json!(32768));
        assert_eq!(sent["response_format"]["type"], json!("json_schema"));
    }

    #[tokio::test]
    async fn discovers_ollama_models_and_calls_native_api_chat_with_num_ctx() {
        use axum::routing::get;

        let captured = Arc::new(Mutex::new(Value::Null));
        let cap_clone = Arc::clone(&captured);

        let app = Router::new()
            .route(
                "/api/tags",
                get(|| async {
                    Json(json!({
                        "models": [
                            {
                                "name": "qwen3-vl:4b-instruct",
                                "size": 3_337_225_651u64,
                                "capabilities": ["completion", "vision", "tools"],
                                "details": { "context_length": 262144 }
                            },
                            {
                                "name": "llama3.1:8b",
                                "size": 4_900_000_000u64,
                                "capabilities": ["completion", "tools"],
                                "details": { "context_length": 131072 }
                            }
                        ]
                    }))
                }),
            )
            .route(
                "/api/chat",
                post(move |Json(body): Json<Value>| {
                    let cap = Arc::clone(&cap_clone);
                    async move {
                        *cap.lock().unwrap() = body;
                        Json(json!({
                            "message": { "role": "assistant", "content": "Hello from local Ollama!" },
                            "done": true,
                            "done_reason": "stop",
                            "prompt_eval_count": 42,
                            "eval_count": 9
                        }))
                    }
                }),
            );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let ledger = Arc::new(Mutex::new(SqlLedger::open_in_memory().unwrap()));
        let broker: Arc<dyn GpuLeasePort> = Arc::new(InMemoryGpuBroker::new(vec![]));
        let engine = LocalInferEngine::new(ledger, broker).unwrap();

        let discovered = engine
            .discover_ollama_slots(&format!("http://{addr}"))
            .await
            .unwrap();
        assert_eq!(discovered.len(), 2);
        let vl = discovered
            .iter()
            .find(|c| c.slot.model_name == "qwen3-vl:4b-instruct")
            .unwrap();
        assert_eq!(vl.slot.tier, ModelTier::LocalVision);
        assert!(vl.slot.supports_vision);
        assert_eq!(vl.preferred_gpu_id.as_deref(), Some("nvidia-0"));

        let resp = engine
            .run_turn(TurnRequest {
                slot_id: vl.slot.id.clone(),
                messages: vec![Message {
                    role: "user".into(),
                    text: "Hi".into(),
                    image_refs: vec![],
                }],
                grammar: GrammarConstraint::None,
                max_output_tokens: 64,
                prefix_cache_key: None,
            })
            .await
            .unwrap();
        assert_eq!(resp.text, "Hello from local Ollama!");
        assert_eq!(resp.usage.prompt_tokens, 42);
        assert_eq!(resp.usage.completion_tokens, 9);
        let sent = captured.lock().unwrap().clone();
        assert_eq!(sent["options"]["num_ctx"], json!(32768));
        assert_eq!(sent["stream"], json!(false));
    }

    #[tokio::test]
    async fn a_computer_without_ollama_hears_so_at_once() {
        let ledger = Arc::new(Mutex::new(SqlLedger::open_in_memory().unwrap()));
        let engine = LocalInferEngine::new(ledger, Arc::new(gpu_lease::InMemoryGpuBroker::new(vec![]))).unwrap();
        // A port that was just free: nothing listens there.
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        for host in ["127.0.0.1", "localhost"] {
            let began = std::time::Instant::now();
            let why = engine.discover_ollama_slots(&format!("http://{host}:{port}")).await.unwrap_err();
            assert!(matches!(why, LocalInferError::NotRunning), "{why}");
            assert!(began.elapsed() < Duration::from_secs(1));
        }
    }

    #[tokio::test]
    async fn localhost_is_heard_on_either_address() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        assert!(listens(&format!("http://localhost:{}", listener.local_addr().unwrap().port())).await);
    }
}
