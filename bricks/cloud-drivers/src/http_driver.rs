//! Concrete HTTP cloud provider adapters behind `infer.turn/v1`.
//!
//! [`HttpCloudDriver`] speaks the native wire format of each supported provider:
//!
//! | Provider | Endpoint | Auth header |
//! |---|---|---|
//! | Anthropic | `POST {base}/v1/messages` | `x-api-key` + `anthropic-version` |
//! | OpenAI | `POST {base}/v1/chat/completions` | `Authorization: Bearer` |
//! | Grok (xAI, OpenAI-compatible) | `POST {base}/v1/chat/completions` | `Authorization: Bearer` |
//! | Gemini | `POST {base}/v1beta/models/{model}:generateContent` | `x-goog-api-key` |
//!
//! HTTP 429 / 5xx responses map to [`InferError::BackendUnavailable`], so an
//! [`EscalatingInferRouter`](crate::EscalatingInferRouter) puts the slot into cooldown and later
//! auto-returns to the primary local model. Raw API keys are resolved per request (from an env var
//! or an explicit secret getter), are never stored in [`CloudProviderConfig`], never serialized,
//! never printed by `Debug`, and are redacted from any error text.

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use infer_port::{
    GrammarConstraint, InferError, InferencePort, Message, ModelSlot, ModelTier, TokenUsage,
    TurnRequest, TurnResponse,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use thiserror::Error;

/// Anthropic Messages API version header value.
pub const ANTHROPIC_VERSION: &str = "2023-06-01";
/// Marker embedded in `BackendUnavailable` reasons carrying a provider `Retry-After` hint.
pub const RETRY_AFTER_MARKER: &str = "retry_after_secs=";
/// Upper bound applied to provider `Retry-After` hints (seconds).
pub const MAX_RETRY_AFTER_SECS: i64 = 3600;

const ERROR_SNIPPET_CHARS: usize = 240;
const REDACTED: &str = "[REDACTED]";

/// Supported cloud inference providers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CloudProviderKind {
    Anthropic,
    OpenAi,
    Gemini,
    /// xAI Grok via its OpenAI-compatible chat completions API.
    Grok,
}

impl CloudProviderKind {
    pub const ALL: [CloudProviderKind; 4] = [
        CloudProviderKind::Anthropic,
        CloudProviderKind::OpenAi,
        CloudProviderKind::Gemini,
        CloudProviderKind::Grok,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            CloudProviderKind::Anthropic => "anthropic",
            CloudProviderKind::OpenAi => "openai",
            CloudProviderKind::Gemini => "gemini",
            CloudProviderKind::Grok => "grok",
        }
    }

    /// Official API origin (no trailing slash, no version path).
    pub fn default_base_url(self) -> &'static str {
        match self {
            CloudProviderKind::Anthropic => "https://api.anthropic.com",
            CloudProviderKind::OpenAi => "https://api.openai.com",
            CloudProviderKind::Gemini => "https://generativelanguage.googleapis.com",
            CloudProviderKind::Grok => "https://api.x.ai",
        }
    }

    /// Conventional environment variable holding the provider API key.
    pub fn default_api_key_env(self) -> &'static str {
        match self {
            CloudProviderKind::Anthropic => "ANTHROPIC_API_KEY",
            CloudProviderKind::OpenAi => "OPENAI_API_KEY",
            CloudProviderKind::Gemini => "GEMINI_API_KEY",
            CloudProviderKind::Grok => "XAI_API_KEY",
        }
    }

    /// Request path (appended to the base URL) for a single non-streaming turn.
    pub fn endpoint_path(self, model_name: &str) -> String {
        match self {
            CloudProviderKind::Anthropic => "/v1/messages".to_string(),
            CloudProviderKind::OpenAi | CloudProviderKind::Grok => {
                "/v1/chat/completions".to_string()
            }
            CloudProviderKind::Gemini => format!("/v1beta/models/{model_name}:generateContent"),
        }
    }
}

impl fmt::Display for CloudProviderKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

fn default_context_tokens() -> u32 {
    128_000
}

fn default_timeout_secs() -> u64 {
    120
}

fn default_tier() -> ModelTier {
    ModelTier::CloudEscalation
}

/// Slot metadata and endpoint settings for one cloud model. Contains no secrets: only the *name*
/// of the environment variable holding the API key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CloudProviderConfig {
    pub slot_id: String,
    pub model_name: String,
    pub kind: CloudProviderKind,
    /// Override for the provider origin (e.g. a loopback mock or proxy). `None` = official API.
    #[serde(default)]
    pub base_url: Option<String>,
    /// Env var name holding the API key. `None` = send no auth header (e.g. local OpenAI-compatible
    /// servers such as `llama-server`).
    #[serde(default)]
    pub api_key_env: Option<String>,
    #[serde(default = "default_tier")]
    pub tier: ModelTier,
    #[serde(default = "default_context_tokens")]
    pub context_tokens: u32,
    #[serde(default)]
    pub supports_vision: bool,
    #[serde(default)]
    pub supports_grammar: bool,
    #[serde(default = "default_timeout_secs")]
    pub timeout_secs: u64,
}

impl CloudProviderConfig {
    /// Creates a config pointing at the official endpoint with the provider's default key env var.
    pub fn new(
        slot_id: impl Into<String>,
        model_name: impl Into<String>,
        kind: CloudProviderKind,
    ) -> Self {
        Self {
            slot_id: slot_id.into(),
            model_name: model_name.into(),
            kind,
            base_url: None,
            api_key_env: Some(kind.default_api_key_env().to_string()),
            tier: ModelTier::CloudEscalation,
            context_tokens: default_context_tokens(),
            supports_vision: true,
            supports_grammar: !matches!(kind, CloudProviderKind::Anthropic),
            timeout_secs: default_timeout_secs(),
        }
    }

    pub fn with_base_url(mut self, base_url: impl Into<String>) -> Self {
        self.base_url = Some(base_url.into());
        self
    }

    pub fn with_api_key_env(mut self, env_name: Option<&str>) -> Self {
        self.api_key_env = env_name.map(str::to_string);
        self
    }

    pub fn with_tier(mut self, tier: ModelTier) -> Self {
        self.tier = tier;
        self
    }

    /// Effective origin with any trailing `/` removed.
    pub fn effective_base_url(&self) -> &str {
        self.base_url
            .as_deref()
            .unwrap_or_else(|| self.kind.default_base_url())
            .trim_end_matches('/')
    }

    pub fn endpoint_url(&self) -> String {
        format!(
            "{}{}",
            self.effective_base_url(),
            self.kind.endpoint_path(&self.model_name)
        )
    }

    pub fn model_slot(&self) -> ModelSlot {
        ModelSlot {
            id: self.slot_id.clone(),
            model_name: self.model_name.clone(),
            tier: self.tier,
            context_tokens: self.context_tokens,
            vram_mb: 0,
            supports_vision: self.supports_vision,
            supports_grammar: self.supports_grammar,
        }
    }

    pub fn validate(&self) -> Result<(), CloudConfigError> {
        if self.slot_id.trim().is_empty() {
            return Err(CloudConfigError::EmptySlotId);
        }
        if self.model_name.trim().is_empty() {
            return Err(CloudConfigError::EmptyModelName);
        }
        let base = self.effective_base_url();
        if !(base.starts_with("http://") || base.starts_with("https://")) {
            return Err(CloudConfigError::InvalidBaseUrl(base.to_string()));
        }
        if let Some(env) = &self.api_key_env
            && env.trim().is_empty()
        {
            return Err(CloudConfigError::EmptyApiKeyEnv);
        }
        Ok(())
    }
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum CloudConfigError {
    #[error("cloud provider slot_id cannot be empty")]
    EmptySlotId,
    #[error("cloud provider model_name cannot be empty")]
    EmptyModelName,
    #[error("cloud provider base_url must start with http:// or https:// (got '{0}')")]
    InvalidBaseUrl(String),
    #[error("api_key_env, when set, must name a non-empty environment variable")]
    EmptyApiKeyEnv,
    #[error("failed to build HTTP client: {0}")]
    HttpClient(String),
}

/// Explicit secret lookup: receives the configured `api_key_env` name, returns the raw key.
pub type SecretGetter = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;

#[derive(Clone)]
enum KeySource {
    Env,
    Getter(SecretGetter),
}

/// Raw API key held only for the duration of one request. Never printed or serialized.
struct ApiSecret(String);

impl ApiSecret {
    fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for ApiSecret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ApiSecret([REDACTED])")
    }
}

/// `InferencePort` adapter calling a cloud provider's HTTP API.
pub struct HttpCloudDriver {
    config: CloudProviderConfig,
    client: reqwest::Client,
    key_source: KeySource,
}

impl fmt::Debug for HttpCloudDriver {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HttpCloudDriver")
            .field("config", &self.config)
            .field(
                "key_source",
                &match self.key_source {
                    KeySource::Env => "env",
                    KeySource::Getter(_) => "secret_getter",
                },
            )
            .finish_non_exhaustive()
    }
}

impl HttpCloudDriver {
    /// Driver that reads the API key from the `api_key_env` environment variable per request.
    pub fn new(config: CloudProviderConfig) -> Result<Self, CloudConfigError> {
        Self::build(config, KeySource::Env)
    }

    /// Driver that resolves the API key through an explicit secret getter (vault, keyring, tests).
    pub fn with_secret_getter(
        config: CloudProviderConfig,
        getter: SecretGetter,
    ) -> Result<Self, CloudConfigError> {
        Self::build(config, KeySource::Getter(getter))
    }

    fn build(config: CloudProviderConfig, key_source: KeySource) -> Result<Self, CloudConfigError> {
        config.validate()?;
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(config.timeout_secs.max(1)))
            .build()
            .map_err(|e| CloudConfigError::HttpClient(e.to_string()))?;
        Ok(Self {
            config,
            client,
            key_source,
        })
    }

    pub fn config(&self) -> &CloudProviderConfig {
        &self.config
    }

    fn resolve_key(&self) -> Result<Option<ApiSecret>, InferError> {
        let Some(env_name) = self.config.api_key_env.as_deref() else {
            return Ok(None);
        };
        let raw = match &self.key_source {
            KeySource::Env => std::env::var(env_name).ok(),
            KeySource::Getter(getter) => getter(env_name),
        };
        match raw {
            Some(k) if !k.trim().is_empty() => Ok(Some(ApiSecret(k.trim().to_string()))),
            _ => Err(InferError::BackendUnavailable(format!(
                "{} API key missing: set environment variable {env_name}",
                self.config.kind
            ))),
        }
    }
}

#[async_trait]
impl InferencePort for HttpCloudDriver {
    async fn list_slots(&self) -> Result<Vec<ModelSlot>, InferError> {
        Ok(vec![self.config.model_slot()])
    }

    async fn run_turn(&self, req: TurnRequest) -> Result<TurnResponse, InferError> {
        if req.slot_id != self.config.slot_id {
            return Err(InferError::UnknownSlot(req.slot_id));
        }
        if !self.config.supports_vision && req.messages.iter().any(|m| !m.image_refs.is_empty()) {
            return Err(InferError::VisionUnsupported(self.config.slot_id.clone()));
        }

        let body = build_request_body(&self.config, &req)?;
        let secret = self.resolve_key()?;
        let kind = self.config.kind;

        let mut rb = self.client.post(self.config.endpoint_url()).json(&body);
        match kind {
            CloudProviderKind::Anthropic => {
                rb = rb.header("anthropic-version", ANTHROPIC_VERSION);
                if let Some(s) = &secret {
                    rb = rb.header("x-api-key", s.expose());
                }
            }
            CloudProviderKind::OpenAi | CloudProviderKind::Grok => {
                if let Some(s) = &secret {
                    rb = rb.bearer_auth(s.expose());
                }
                if kind == CloudProviderKind::Grok
                    && let Some(key) = &req.prefix_cache_key
                {
                    // xAI routes requests sharing a conversation id to warm prompt caches.
                    rb = rb.header("x-grok-conv-id", key.as_str());
                }
            }
            CloudProviderKind::Gemini => {
                if let Some(s) = &secret {
                    rb = rb.header("x-goog-api-key", s.expose());
                }
            }
        }

        let secret_str = secret.as_ref().map(ApiSecret::expose);
        let resp = rb.send().await.map_err(|e| {
            InferError::BackendUnavailable(redact(
                &format!("{kind} request failed: {}", e.without_url()),
                secret_str,
            ))
        })?;

        let status = resp.status();
        if !status.is_success() {
            let retry_after = resp
                .headers()
                .get(reqwest::header::RETRY_AFTER)
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.trim().parse::<u64>().ok());
            let text = resp.text().await.unwrap_or_default();
            return Err(map_http_failure(
                kind,
                &self.config.slot_id,
                status.as_u16(),
                retry_after,
                &text,
                secret_str,
            ));
        }

        let value: Value = resp.json().await.map_err(|e| {
            InferError::BackendUnavailable(redact(
                &format!("{kind} returned an unreadable response: {}", e.without_url()),
                secret_str,
            ))
        })?;
        parse_response(kind, &value)
    }
}

/// Classifies a non-success HTTP status into an `InferError`.
///
/// * `404` -> [`InferError::UnknownSlot`] (model/endpoint not found; not a transient condition).
/// * everything else (429 rate limits, 5xx/529 outages, auth or request rejections) ->
///   [`InferError::BackendUnavailable`] so routers fall back and cool down the slot.
///
/// The provider error message is truncated and any occurrence of the API key is redacted.
pub fn map_http_failure(
    kind: CloudProviderKind,
    slot_id: &str,
    status: u16,
    retry_after_secs: Option<u64>,
    body: &str,
    secret: Option<&str>,
) -> InferError {
    if status == 404 {
        return InferError::UnknownSlot(slot_id.to_string());
    }
    let category = match status {
        429 => "rate limited",
        500 | 502 | 503 | 504 | 529 => "overloaded or unavailable",
        401 | 403 => "authentication rejected",
        _ => "request rejected",
    };
    let mut reason = format!("{kind} {category} (HTTP {status})");
    if let Some(secs) = retry_after_secs {
        reason.push_str(&format!(" {RETRY_AFTER_MARKER}{secs}"));
    }
    let detail = provider_error_message(body);
    if !detail.is_empty() {
        reason.push_str(": ");
        reason.push_str(&detail);
    }
    InferError::BackendUnavailable(redact(&reason, secret))
}

/// Extracts the provider's `Retry-After` hint (seconds, clamped to `1..=3600`) from a
/// `BackendUnavailable` reason produced by [`map_http_failure`].
pub fn retry_after_hint(reason: &str) -> Option<i64> {
    let idx = reason.find(RETRY_AFTER_MARKER)?;
    let digits: String = reason[idx + RETRY_AFTER_MARKER.len()..]
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    let secs: i64 = digits.parse().ok()?;
    Some(secs.clamp(1, MAX_RETRY_AFTER_SECS))
}

fn provider_error_message(body: &str) -> String {
    let msg = serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|v| {
            let err = v.get("error")?;
            err.get("message")
                .and_then(Value::as_str)
                .map(str::to_string)
                .or_else(|| err.as_str().map(str::to_string))
        })
        .unwrap_or_else(|| body.trim().to_string());
    msg.chars().take(ERROR_SNIPPET_CHARS).collect()
}

fn redact(text: &str, secret: Option<&str>) -> String {
    match secret {
        Some(s) if !s.is_empty() => text.replace(s, REDACTED),
        _ => text.to_string(),
    }
}

enum ImageRef<'a> {
    Data { mime: &'a str, base64: &'a str },
    Url(&'a str),
}

/// Image refs must already be resolved to `data:<mime>;base64,...` URLs (all providers) or
/// `http(s)://` URLs (Anthropic, OpenAI, Grok). Bare asset ids are rejected.
fn parse_image_ref<'a>(r: &'a str, slot_id: &str) -> Result<ImageRef<'a>, InferError> {
    if let Some(rest) = r.strip_prefix("data:")
        && let Some((meta, data)) = rest.split_once(',')
        && let Some(mime) = meta.strip_suffix(";base64")
        && !mime.is_empty()
    {
        return Ok(ImageRef::Data { mime, base64: data });
    }
    if r.starts_with("https://") || r.starts_with("http://") {
        return Ok(ImageRef::Url(r));
    }
    Err(InferError::VisionUnsupported(slot_id.to_string()))
}

fn is_assistant(role: &str) -> bool {
    matches!(role, "assistant" | "model" | "bot")
}

fn system_and_conversation(req: &TurnRequest, kind: CloudProviderKind) -> (String, Vec<&Message>) {
    let mut system: Vec<String> = req
        .messages
        .iter()
        .filter(|m| m.role == "system")
        .map(|m| m.text.clone())
        .collect();
    match &req.grammar {
        GrammarConstraint::JsonSchema(schema) if kind == CloudProviderKind::Anthropic => {
            system.push(format!(
                "Respond with a single JSON value that validates against this JSON Schema, with no surrounding prose:\n{schema}"
            ));
        }
        GrammarConstraint::Gbnf(grammar) => {
            system.push(format!(
                "Respond strictly in the format described by this GBNF grammar:\n{grammar}"
            ));
        }
        _ => {}
    }
    let convo = req.messages.iter().filter(|m| m.role != "system").collect();
    (system.join("\n\n"), convo)
}

/// Builds the exact provider-native JSON request body for a turn.
pub fn build_request_body(
    config: &CloudProviderConfig,
    req: &TurnRequest,
) -> Result<Value, InferError> {
    let kind = config.kind;
    let slot = config.slot_id.as_str();
    let (system, convo) = system_and_conversation(req, kind);
    let max_tokens = req.max_output_tokens.max(1);

    match kind {
        CloudProviderKind::Anthropic => {
            let mut messages = Vec::with_capacity(convo.len());
            for m in convo {
                let role = if is_assistant(&m.role) { "assistant" } else { "user" };
                let content = if m.image_refs.is_empty() {
                    Value::String(m.text.clone())
                } else {
                    let mut blocks = Vec::new();
                    for r in &m.image_refs {
                        blocks.push(match parse_image_ref(r, slot)? {
                            ImageRef::Data { mime, base64 } => json!({
                                "type": "image",
                                "source": {"type": "base64", "media_type": mime, "data": base64}
                            }),
                            ImageRef::Url(url) => json!({
                                "type": "image",
                                "source": {"type": "url", "url": url}
                            }),
                        });
                    }
                    blocks.push(json!({"type": "text", "text": m.text}));
                    Value::Array(blocks)
                };
                messages.push(json!({"role": role, "content": content}));
            }
            let mut body = Map::new();
            body.insert("model".into(), json!(config.model_name));
            body.insert("max_tokens".into(), json!(max_tokens));
            if !system.is_empty() {
                body.insert("system".into(), json!(system));
            }
            body.insert("messages".into(), Value::Array(messages));
            Ok(Value::Object(body))
        }
        CloudProviderKind::OpenAi | CloudProviderKind::Grok => {
            let mut messages = Vec::with_capacity(convo.len() + 1);
            if !system.is_empty() {
                messages.push(json!({"role": "system", "content": system}));
            }
            for m in convo {
                // Tool results without call ids are replayed as user-visible context.
                let role = if is_assistant(&m.role) { "assistant" } else { "user" };
                let content = if m.image_refs.is_empty() {
                    Value::String(m.text.clone())
                } else {
                    let mut parts = vec![json!({"type": "text", "text": m.text})];
                    for r in &m.image_refs {
                        // Validate the ref; OpenAI accepts both data: and http(s) URLs verbatim.
                        parse_image_ref(r, slot)?;
                        parts.push(json!({"type": "image_url", "image_url": {"url": r}}));
                    }
                    Value::Array(parts)
                };
                messages.push(json!({"role": role, "content": content}));
            }
            let mut body = Map::new();
            body.insert("model".into(), json!(config.model_name));
            body.insert("messages".into(), Value::Array(messages));
            let max_key = if kind == CloudProviderKind::OpenAi {
                "max_completion_tokens"
            } else {
                "max_tokens"
            };
            body.insert(max_key.into(), json!(max_tokens));
            if let GrammarConstraint::JsonSchema(schema) = &req.grammar {
                body.insert(
                    "response_format".into(),
                    json!({
                        "type": "json_schema",
                        "json_schema": {"name": "catbot_turn", "schema": schema}
                    }),
                );
            }
            if kind == CloudProviderKind::OpenAi
                && let Some(key) = &req.prefix_cache_key
            {
                body.insert("prompt_cache_key".into(), json!(key));
            }
            Ok(Value::Object(body))
        }
        CloudProviderKind::Gemini => {
            let mut contents = Vec::with_capacity(convo.len());
            for m in convo {
                let role = if is_assistant(&m.role) { "model" } else { "user" };
                let mut parts = vec![json!({"text": m.text})];
                for r in &m.image_refs {
                    match parse_image_ref(r, slot)? {
                        ImageRef::Data { mime, base64 } => parts.push(json!({
                            "inlineData": {"mimeType": mime, "data": base64}
                        })),
                        // generateContent cannot fetch arbitrary URLs inline.
                        ImageRef::Url(_) => {
                            return Err(InferError::VisionUnsupported(slot.to_string()));
                        }
                    }
                }
                contents.push(json!({"role": role, "parts": parts}));
            }
            let mut generation = Map::new();
            generation.insert("maxOutputTokens".into(), json!(max_tokens));
            if let GrammarConstraint::JsonSchema(schema) = &req.grammar {
                generation.insert("responseMimeType".into(), json!("application/json"));
                generation.insert("responseJsonSchema".into(), schema.clone());
            }
            let mut body = Map::new();
            body.insert("contents".into(), Value::Array(contents));
            if !system.is_empty() {
                body.insert(
                    "systemInstruction".into(),
                    json!({"parts": [{"text": system}]}),
                );
            }
            body.insert("generationConfig".into(), Value::Object(generation));
            Ok(Value::Object(body))
        }
    }
}

fn u32_at(v: &Value, ptr: &str) -> u32 {
    v.pointer(ptr)
        .and_then(Value::as_u64)
        .map(|n| u32::try_from(n).unwrap_or(u32::MAX))
        .unwrap_or(0)
}

fn malformed(kind: CloudProviderKind, what: &str) -> InferError {
    InferError::BackendUnavailable(format!("{kind} returned a malformed response: {what}"))
}

/// Extracts text, finish reason, and `TokenUsage` from a provider-native response body.
///
/// Finish reasons are normalised to `stop` / `length` where the provider has an equivalent.
pub fn parse_response(kind: CloudProviderKind, v: &Value) -> Result<TurnResponse, InferError> {
    if let Some(err) = v.get("error").filter(|e| !e.is_null()) {
        let msg = err
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("unknown error");
        return Err(InferError::BackendUnavailable(format!(
            "{kind} returned an error: {}",
            msg.chars().take(ERROR_SNIPPET_CHARS).collect::<String>()
        )));
    }
    match kind {
        CloudProviderKind::Anthropic => {
            let blocks = v
                .get("content")
                .and_then(Value::as_array)
                .ok_or_else(|| malformed(kind, "missing content"))?;
            let text: String = blocks
                .iter()
                .filter(|b| b.get("type").and_then(Value::as_str) == Some("text"))
                .filter_map(|b| b.get("text").and_then(Value::as_str))
                .collect();
            let finish_reason = match v.get("stop_reason").and_then(Value::as_str) {
                Some("end_turn") | Some("stop_sequence") => "stop".to_string(),
                Some("max_tokens") => "length".to_string(),
                Some(other) => other.to_string(),
                None => "stop".to_string(),
            };
            let cache_read = u32_at(v, "/usage/cache_read_input_tokens");
            let cache_write = u32_at(v, "/usage/cache_creation_input_tokens");
            let input = u32_at(v, "/usage/input_tokens");
            Ok(TurnResponse {
                text,
                usage: TokenUsage {
                    prompt_tokens: input.saturating_add(cache_read).saturating_add(cache_write),
                    cached_prompt_tokens: cache_read,
                    completion_tokens: u32_at(v, "/usage/output_tokens"),
                },
                finish_reason,
            })
        }
        CloudProviderKind::OpenAi | CloudProviderKind::Grok => {
            let choice = v
                .pointer("/choices/0")
                .ok_or_else(|| malformed(kind, "missing choices[0]"))?;
            let text = match choice.pointer("/message/content") {
                Some(Value::String(s)) => s.clone(),
                Some(Value::Array(parts)) => parts
                    .iter()
                    .filter_map(|p| p.get("text").and_then(Value::as_str))
                    .collect(),
                _ => String::new(),
            };
            let finish_reason = choice
                .get("finish_reason")
                .and_then(Value::as_str)
                .unwrap_or("stop")
                .to_string();
            Ok(TurnResponse {
                text,
                usage: TokenUsage {
                    prompt_tokens: u32_at(v, "/usage/prompt_tokens"),
                    cached_prompt_tokens: u32_at(v, "/usage/prompt_tokens_details/cached_tokens"),
                    completion_tokens: u32_at(v, "/usage/completion_tokens"),
                },
                finish_reason,
            })
        }
        CloudProviderKind::Gemini => {
            let usage = TokenUsage {
                prompt_tokens: u32_at(v, "/usageMetadata/promptTokenCount"),
                cached_prompt_tokens: u32_at(v, "/usageMetadata/cachedContentTokenCount"),
                completion_tokens: u32_at(v, "/usageMetadata/candidatesTokenCount")
                    .saturating_add(u32_at(v, "/usageMetadata/thoughtsTokenCount")),
            };
            let Some(candidate) = v.pointer("/candidates/0") else {
                if let Some(block) = v
                    .pointer("/promptFeedback/blockReason")
                    .and_then(Value::as_str)
                {
                    return Ok(TurnResponse {
                        text: String::new(),
                        usage,
                        finish_reason: format!("blocked:{}", block.to_ascii_lowercase()),
                    });
                }
                return Err(malformed(kind, "missing candidates[0]"));
            };
            let text: String = candidate
                .pointer("/content/parts")
                .and_then(Value::as_array)
                .map(|parts| {
                    parts
                        .iter()
                        .filter(|p| p.get("thought").and_then(Value::as_bool) != Some(true))
                        .filter_map(|p| p.get("text").and_then(Value::as_str))
                        .collect()
                })
                .unwrap_or_default();
            let finish_reason = match candidate.get("finishReason").and_then(Value::as_str) {
                Some("STOP") | None => "stop".to_string(),
                Some("MAX_TOKENS") => "length".to_string(),
                Some(other) => other.to_ascii_lowercase(),
            };
            Ok(TurnResponse {
                text,
                usage,
                finish_reason,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::EscalatingInferRouter;
    use axum::Router;
    use axum::body::Bytes;
    use axum::extract::State;
    use axum::http::{HeaderMap, HeaderValue, StatusCode, Uri};
    use axum::response::{IntoResponse, Response};
    use std::collections::HashMap;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicU16, Ordering};

    #[derive(Debug, Clone)]
    struct Captured {
        path: String,
        headers: HashMap<String, String>,
        body: Value,
    }

    #[derive(Clone)]
    struct MockState {
        captured: Arc<Mutex<Vec<Captured>>>,
        status: Arc<AtomicU16>,
        reply: Arc<Mutex<Value>>,
        retry_after: Option<&'static str>,
    }

    struct Mock {
        base_url: String,
        state: MockState,
    }

    impl Mock {
        fn hits(&self) -> usize {
            self.state.captured.lock().unwrap().len()
        }
        fn last(&self) -> Captured {
            self.state.captured.lock().unwrap().last().cloned().unwrap()
        }
        fn set_status(&self, code: u16) {
            self.state.status.store(code, Ordering::SeqCst);
        }
    }

    async fn mock_handler(
        State(st): State<MockState>,
        uri: Uri,
        headers: HeaderMap,
        body: Bytes,
    ) -> Response {
        let hdrs = headers
            .iter()
            .map(|(k, v)| (k.as_str().to_string(), v.to_str().unwrap_or("").to_string()))
            .collect();
        st.captured.lock().unwrap().push(Captured {
            path: uri.path().to_string(),
            headers: hdrs,
            body: serde_json::from_slice(&body).unwrap_or(Value::Null),
        });
        let code = StatusCode::from_u16(st.status.load(Ordering::SeqCst)).unwrap();
        let payload = if code.is_success() {
            st.reply.lock().unwrap().clone()
        } else {
            json!({"error": {"type": "rate_limit_error", "message": format!("slow down (status {})", code.as_u16())}})
        };
        let mut resp = (code, axum::Json(payload)).into_response();
        if !code.is_success()
            && let Some(ra) = st.retry_after
        {
            resp.headers_mut()
                .insert("retry-after", HeaderValue::from_static(ra));
        }
        resp
    }

    async fn spawn_mock(status: u16, reply: Value, retry_after: Option<&'static str>) -> Mock {
        let state = MockState {
            captured: Arc::new(Mutex::new(Vec::new())),
            status: Arc::new(AtomicU16::new(status)),
            reply: Arc::new(Mutex::new(reply)),
            retry_after,
        };
        let app = Router::new()
            .fallback(mock_handler)
            .with_state(state.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Mock {
            base_url: format!("http://{addr}/"),
            state,
        }
    }

    const SECRET: &str = "sk-test-SUPER-SECRET-0123456789";

    fn getter() -> SecretGetter {
        Arc::new(|name: &str| name.starts_with("CATBOT_TEST_").then(|| SECRET.to_string()))
    }

    fn msg(role: &str, text: &str) -> Message {
        Message {
            role: role.into(),
            text: text.into(),
            image_refs: vec![],
        }
    }

    fn turn(slot: &str, grammar: GrammarConstraint) -> TurnRequest {
        TurnRequest {
            slot_id: slot.into(),
            messages: vec![
                msg("system", "You are Catbot."),
                msg("user", "hi"),
                msg("assistant", "hello!"),
                msg("user", "summarise the plan"),
            ],
            grammar,
            max_output_tokens: 256,
            prefix_cache_key: Some("thread-42".into()),
        }
    }

    fn cfg(kind: CloudProviderKind, slot: &str, model: &str, base: &str) -> CloudProviderConfig {
        CloudProviderConfig::new(slot, model, kind)
            .with_base_url(base)
            .with_api_key_env(Some("CATBOT_TEST_KEY"))
    }

    #[test]
    fn config_defaults_endpoints_and_never_serializes_secrets() {
        let c = CloudProviderConfig::new("cloud-claude", "claude-sonnet-4-5", CloudProviderKind::Anthropic);
        assert_eq!(c.endpoint_url(), "https://api.anthropic.com/v1/messages");
        assert_eq!(c.api_key_env.as_deref(), Some("ANTHROPIC_API_KEY"));
        let g = CloudProviderConfig::new("g", "gemini-2.5-pro", CloudProviderKind::Gemini);
        assert_eq!(
            g.endpoint_url(),
            "https://generativelanguage.googleapis.com/v1beta/models/gemini-2.5-pro:generateContent"
        );
        let x = CloudProviderConfig::new("x", "grok-4", CloudProviderKind::Grok)
            .with_base_url("http://127.0.0.1:9/");
        assert_eq!(x.endpoint_url(), "http://127.0.0.1:9/v1/chat/completions");
        assert_eq!(
            CloudProviderConfig::new("o", "gpt-5", CloudProviderKind::OpenAi).endpoint_url(),
            "https://api.openai.com/v1/chat/completions"
        );

        let json = serde_json::to_string(&c).unwrap();
        let back: CloudProviderConfig = serde_json::from_str(&json).unwrap();
        assert_eq!(back, c);
        assert!(
            c.clone()
                .with_base_url("ftp://nope")
                .validate()
                .is_err_and(|e| matches!(e, CloudConfigError::InvalidBaseUrl(_)))
        );

        let driver = HttpCloudDriver::with_secret_getter(
            c.with_api_key_env(Some("CATBOT_TEST_KEY")),
            getter(),
        )
        .unwrap();
        let dbg = format!("{driver:?}");
        assert!(!dbg.contains(SECRET));
        assert!(dbg.contains("secret_getter"));
        assert_eq!(format!("{:?}", ApiSecret(SECRET.into())), "ApiSecret([REDACTED])");
    }

    #[tokio::test]
    async fn anthropic_payload_headers_and_usage() {
        let mock = spawn_mock(
            200,
            json!({
                "id": "msg_1", "type": "message", "role": "assistant",
                "content": [{"type": "text", "text": "Plan: "}, {"type": "text", "text": "ship it"}],
                "stop_reason": "end_turn",
                "usage": {"input_tokens": 20, "cache_read_input_tokens": 80, "cache_creation_input_tokens": 0, "output_tokens": 7}
            }),
            None,
        )
        .await;
        let driver = HttpCloudDriver::with_secret_getter(
            cfg(CloudProviderKind::Anthropic, "cloud-claude", "claude-sonnet-4-5", &mock.base_url),
            getter(),
        )
        .unwrap();

        let schema = json!({"type": "object", "properties": {"ok": {"type": "boolean"}}});
        let resp = driver
            .run_turn(turn("cloud-claude", GrammarConstraint::JsonSchema(schema)))
            .await
            .unwrap();
        assert_eq!(resp.text, "Plan: ship it");
        assert_eq!(resp.finish_reason, "stop");
        assert_eq!(
            resp.usage,
            TokenUsage { prompt_tokens: 100, cached_prompt_tokens: 80, completion_tokens: 7 }
        );

        let cap = mock.last();
        assert_eq!(cap.path, "/v1/messages");
        assert_eq!(cap.headers["x-api-key"], SECRET);
        assert_eq!(cap.headers["anthropic-version"], ANTHROPIC_VERSION);
        assert!(!cap.headers.contains_key("authorization"));
        assert_eq!(cap.body["model"], "claude-sonnet-4-5");
        assert_eq!(cap.body["max_tokens"], 256);
        let system = cap.body["system"].as_str().unwrap();
        assert!(system.starts_with("You are Catbot."));
        assert!(system.contains("JSON Schema"));
        assert_eq!(
            cap.body["messages"],
            json!([
                {"role": "user", "content": "hi"},
                {"role": "assistant", "content": "hello!"},
                {"role": "user", "content": "summarise the plan"}
            ])
        );
    }

    #[tokio::test]
    async fn openai_and_grok_chat_completions_payloads() {
        let reply = json!({
            "id": "chatcmpl-1",
            "choices": [{"index": 0, "message": {"role": "assistant", "content": "{\"ok\":true}"}, "finish_reason": "stop"}],
            "usage": {"prompt_tokens": 50, "completion_tokens": 5, "prompt_tokens_details": {"cached_tokens": 32}}
        });
        for (kind, model, max_key) in [
            (CloudProviderKind::OpenAi, "gpt-5-mini", "max_completion_tokens"),
            (CloudProviderKind::Grok, "grok-4-fast", "max_tokens"),
        ] {
            let mock = spawn_mock(200, reply.clone(), None).await;
            let driver = HttpCloudDriver::with_secret_getter(
                cfg(kind, "cloud-slot", model, &mock.base_url),
                getter(),
            )
            .unwrap();
            let schema = json!({"type": "object", "properties": {"ok": {"type": "boolean"}}});
            let resp = driver
                .run_turn(turn("cloud-slot", GrammarConstraint::JsonSchema(schema.clone())))
                .await
                .unwrap();
            assert_eq!(resp.text, "{\"ok\":true}");
            assert_eq!(
                resp.usage,
                TokenUsage { prompt_tokens: 50, cached_prompt_tokens: 32, completion_tokens: 5 }
            );

            let cap = mock.last();
            assert_eq!(cap.path, "/v1/chat/completions", "{kind}");
            assert_eq!(cap.headers["authorization"], format!("Bearer {SECRET}"));
            assert_eq!(cap.body["model"], model);
            assert_eq!(cap.body[max_key], 256);
            assert_eq!(
                cap.body["messages"],
                json!([
                    {"role": "system", "content": "You are Catbot."},
                    {"role": "user", "content": "hi"},
                    {"role": "assistant", "content": "hello!"},
                    {"role": "user", "content": "summarise the plan"}
                ])
            );
            assert_eq!(cap.body["response_format"]["type"], "json_schema");
            assert_eq!(cap.body["response_format"]["json_schema"]["schema"], schema);
            match kind {
                CloudProviderKind::OpenAi => {
                    assert_eq!(cap.body["prompt_cache_key"], "thread-42");
                }
                _ => {
                    assert_eq!(cap.headers["x-grok-conv-id"], "thread-42");
                    assert!(cap.body.get("prompt_cache_key").is_none());
                }
            }
        }
    }

    #[tokio::test]
    async fn gemini_generate_content_payload_with_inline_image() {
        let mock = spawn_mock(
            200,
            json!({
                "candidates": [{
                    "content": {"role": "model", "parts": [
                        {"text": "thinking...", "thought": true},
                        {"text": "A cat on a mat."}
                    ]},
                    "finishReason": "MAX_TOKENS"
                }],
                "usageMetadata": {"promptTokenCount": 300, "cachedContentTokenCount": 100, "candidatesTokenCount": 9, "thoughtsTokenCount": 3}
            }),
            None,
        )
        .await;
        let driver = HttpCloudDriver::with_secret_getter(
            cfg(CloudProviderKind::Gemini, "cloud-gemini", "gemini-2.5-flash", &mock.base_url),
            getter(),
        )
        .unwrap();
        let mut req = turn("cloud-gemini", GrammarConstraint::None);
        req.messages[3].image_refs = vec!["data:image/png;base64,iVBORw0KGgo=".into()];
        let resp = driver.run_turn(req).await.unwrap();
        assert_eq!(resp.text, "A cat on a mat.");
        assert_eq!(resp.finish_reason, "length");
        assert_eq!(
            resp.usage,
            TokenUsage { prompt_tokens: 300, cached_prompt_tokens: 100, completion_tokens: 12 }
        );

        let cap = mock.last();
        assert_eq!(cap.path, "/v1beta/models/gemini-2.5-flash:generateContent");
        assert_eq!(cap.headers["x-goog-api-key"], SECRET);
        assert_eq!(
            cap.body["systemInstruction"],
            json!({"parts": [{"text": "You are Catbot."}]})
        );
        assert_eq!(cap.body["generationConfig"], json!({"maxOutputTokens": 256}));
        assert_eq!(
            cap.body["contents"],
            json!([
                {"role": "user", "parts": [{"text": "hi"}]},
                {"role": "model", "parts": [{"text": "hello!"}]},
                {"role": "user", "parts": [
                    {"text": "summarise the plan"},
                    {"inlineData": {"mimeType": "image/png", "data": "iVBORw0KGgo="}}
                ]}
            ])
        );

        // Unresolved asset ids are rejected before any network call.
        let mut bad = turn("cloud-gemini", GrammarConstraint::None);
        bad.messages[1].image_refs = vec!["asset-123".into()];
        assert_eq!(
            driver.run_turn(bad).await.unwrap_err(),
            InferError::VisionUnsupported("cloud-gemini".into())
        );
        assert_eq!(mock.hits(), 1);
    }

    #[tokio::test]
    async fn maps_429_503_and_redacts_keys_and_missing_env_key() {
        let mock = spawn_mock(429, json!({}), Some("17")).await;
        let driver = HttpCloudDriver::with_secret_getter(
            cfg(CloudProviderKind::OpenAi, "cloud-gpt", "gpt-5", &mock.base_url),
            getter(),
        )
        .unwrap();

        let err = driver
            .run_turn(turn("cloud-gpt", GrammarConstraint::None))
            .await
            .unwrap_err();
        let InferError::BackendUnavailable(reason) = &err else {
            panic!("expected BackendUnavailable, got {err:?}");
        };
        assert!(reason.contains("rate limited (HTTP 429)"), "{reason}");
        assert_eq!(retry_after_hint(reason), Some(17));

        mock.set_status(503);
        let err = driver
            .run_turn(turn("cloud-gpt", GrammarConstraint::None))
            .await
            .unwrap_err();
        assert!(matches!(&err, InferError::BackendUnavailable(r) if r.contains("HTTP 503")));

        mock.set_status(404);
        assert_eq!(
            driver
                .run_turn(turn("cloud-gpt", GrammarConstraint::None))
                .await
                .unwrap_err(),
            InferError::UnknownSlot("cloud-gpt".into())
        );

        // Provider echoing the key back in an error body is redacted.
        let echoed = map_http_failure(
            CloudProviderKind::Anthropic,
            "s",
            401,
            None,
            &format!("{{\"error\":{{\"message\":\"invalid x-api-key {SECRET}\"}}}}"),
            Some(SECRET),
        );
        let InferError::BackendUnavailable(r) = echoed else { panic!() };
        assert!(!r.contains(SECRET) && r.contains("[REDACTED]"), "{r}");

        // Wrong slot never reaches the network.
        assert_eq!(
            driver
                .run_turn(turn("other-slot", GrammarConstraint::None))
                .await
                .unwrap_err(),
            InferError::UnknownSlot("other-slot".into())
        );

        // Env-sourced key that is not set fails fast without sending a request.
        let hits_before = mock.hits();
        let env_driver = HttpCloudDriver::new(
            cfg(CloudProviderKind::Anthropic, "cloud-claude", "claude", &mock.base_url)
                .with_api_key_env(Some("CATBOT_DEFINITELY_UNSET_KEY_9F3A")),
        )
        .unwrap();
        let err = env_driver
            .run_turn(turn("cloud-claude", GrammarConstraint::None))
            .await
            .unwrap_err();
        assert!(
            matches!(&err, InferError::BackendUnavailable(r) if r.contains("CATBOT_DEFINITELY_UNSET_KEY_9F3A"))
        );
        assert_eq!(mock.hits(), hits_before);
    }

    #[tokio::test]
    async fn router_falls_over_on_429_and_returns_to_local_primary_after_cooldown() {
        // Local primary: an OpenAI-compatible llama-server (no API key) that starts rate limited.
        let local = spawn_mock(
            429,
            json!({
                "choices": [{"message": {"role": "assistant", "content": "from-local"}, "finish_reason": "stop"}],
                "usage": {"prompt_tokens": 10, "completion_tokens": 2}
            }),
            None,
        )
        .await;
        let cloud = spawn_mock(
            200,
            json!({
                "content": [{"type": "text", "text": "from-cloud"}],
                "stop_reason": "end_turn",
                "usage": {"input_tokens": 12, "output_tokens": 3}
            }),
            None,
        )
        .await;

        let primary = HttpCloudDriver::new(
            CloudProviderConfig::new("local-qwen", "qwen3-14b", CloudProviderKind::OpenAi)
                .with_base_url(&local.base_url)
                .with_api_key_env(None)
                .with_tier(ModelTier::LocalPrimary),
        )
        .unwrap();
        let fallback = HttpCloudDriver::with_secret_getter(
            cfg(CloudProviderKind::Anthropic, "cloud-claude", "claude-sonnet-4-5", &cloud.base_url),
            getter(),
        )
        .unwrap();
        let router = EscalatingInferRouter::new(
            Arc::new(primary),
            Some(("cloud-claude".into(), Arc::new(fallback))),
            1,
        );

        let slots = router.list_slots().await.unwrap();
        assert_eq!(slots[0].tier, ModelTier::LocalPrimary);
        assert_eq!(slots[1].tier, ModelTier::CloudEscalation);

        // 429 on the local primary -> cloud answers and the primary enters cooldown.
        let r1 = router.run_turn(turn("local-qwen", GrammarConstraint::None)).await.unwrap();
        assert_eq!(r1.text, "from-cloud");
        assert_eq!(local.hits(), 1);
        assert!(!local.last().headers.contains_key("authorization"));
        assert_eq!(router.active_cooldowns().len(), 1);

        // While cooling down the primary is not even contacted.
        let r2 = router.run_turn(turn("local-qwen", GrammarConstraint::None)).await.unwrap();
        assert_eq!(r2.text, "from-cloud");
        assert_eq!(local.hits(), 1);
        assert_eq!(cloud.hits(), 2);
        assert_eq!(cloud.last().body["model"], "claude-sonnet-4-5");

        // Primary recovers; after the real cooldown elapses the router auto-returns to it.
        local.set_status(200);
        tokio::time::sleep(Duration::from_millis(1_100)).await;
        let r3 = router.run_turn(turn("local-qwen", GrammarConstraint::None)).await.unwrap();
        assert_eq!(r3.text, "from-local");
        assert_eq!(local.hits(), 2);
        assert_eq!(cloud.hits(), 2);
        assert!(router.active_cooldowns().is_empty());
    }

    #[tokio::test]
    async fn router_honours_provider_retry_after_hint() {
        let local = spawn_mock(429, json!({}), Some("30")).await;
        let cloud = spawn_mock(
            200,
            json!({"candidates": [{"content": {"parts": [{"text": "gemini-up"}]}, "finishReason": "STOP"}]}),
            None,
        )
        .await;
        let primary = HttpCloudDriver::new(
            CloudProviderConfig::new("local-qwen", "qwen", CloudProviderKind::OpenAi)
                .with_base_url(&local.base_url)
                .with_api_key_env(None),
        )
        .unwrap();
        let fallback = HttpCloudDriver::with_secret_getter(
            cfg(CloudProviderKind::Gemini, "cloud-gemini", "gemini-2.5-flash", &cloud.base_url),
            getter(),
        )
        .unwrap();
        let router = EscalatingInferRouter::new(
            Arc::new(primary),
            Some(("cloud-gemini".into(), Arc::new(fallback))),
            1,
        );
        let before = chrono::Utc::now();
        let r = router.run_turn(turn("local-qwen", GrammarConstraint::None)).await.unwrap();
        assert_eq!(r.text, "gemini-up");
        let cds = router.active_cooldowns();
        assert_eq!(cds.len(), 1);
        assert!(cds[0].retry_after >= before + chrono::Duration::seconds(29));
        assert!(cds[0].retry_after <= before + chrono::Duration::seconds(32));
    }
}
