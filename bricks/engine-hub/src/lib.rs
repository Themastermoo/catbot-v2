//! V1-Parity AI Engine Catalog, 0600 Secret Key Store, One-Button CLI Sign-In,
//! and Unified Account/API/Local Turn Runner (`engine.hub/v1`).
//!
//! Organizes all 31 Catbot V1 AI engines under Moo's three exact headings:
//! 1. **Signed in with an account** (Claude Code, Codex, ChatGPT plan, Antigravity, Grok CLI,
//!    GitHub Copilot, Cursor, OpenCode, Qwen Code, Kimi Code, Droid, Cline, Kiro, Hermes,
//!    DeepSeek Harness, Muse Code, Pi, OMP, Command Code)
//! 2. **API keys** (OpenAI, Claude, Gemini, Grok, Groq, Mistral, Cerebras, DeepSeek,
//!    OpenRouter, MiniMax)
//! 3. **On this computer** (Ollama, LM Studio)

mod stream;
pub use stream::HubOutcome;

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use infer_port::TokenUsage;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use thiserror::Error;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::sync::watch;
use uuid::Uuid;

pub const CONTRACT: &str = "engine.hub/v1";
pub const ANTHROPIC_VERSION: &str = "2023-06-01";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EngineGroup {
    Account,
    Api,
    Local,
}

impl EngineGroup {
    pub fn heading(self) -> &'static str {
        match self {
            Self::Account => "Signed in with an account",
            Self::Api => "API keys",
            Self::Local => "On this computer",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EngineProtocol {
    ClaudeCli,
    CodexCli,
    AcpAgent,
    AnthropicApi,
    OpenAiCompatApi,
    OllamaNative,
    LmStudioApi,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelChoice {
    pub id: String,
    pub label: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EngineDescriptor {
    pub id: String,
    pub name: String,
    pub group: EngineGroup,
    pub group_heading: String,
    pub protocol: EngineProtocol,
    pub base_url: String,
    pub key_env: String,
    pub needs_key: bool,
    pub key_page: String,
    pub program: String,
    pub install_hint: String,
    pub sign_in_hint: String,
    pub sign_in_with: Option<String>,
    pub default_model: String,
    pub models: Vec<ModelChoice>,
    pub installed: bool,
    pub ready: bool,
    pub key_last4: Option<String>,
    pub status_note: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FallbackEntry {
    pub engine: String,
    #[serde(default)]
    pub model: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatTurnMessage {
    pub role: String,
    pub content: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolSpec {
    pub name: String,
    pub description: String,
    pub parameters: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NativeToolCall {
    pub id: String,
    pub name: String,
    pub arguments: Value,
}

#[derive(Debug, Clone)]
pub struct EngineTurnRequest {
    pub engine_id: String,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub approval_mode: String,
    pub system_prompt: String,
    pub messages: Vec<ChatTurnMessage>,
    pub tools: Vec<ToolSpec>,
    pub workspace_dir: PathBuf,
    pub max_tokens: u32,
    pub ollama_num_ctx: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EngineTurnResult {
    pub text: String,
    pub tool_calls: Vec<NativeToolCall>,
    pub usage: TokenUsage,
    pub used_engine_id: String,
    pub used_engine_name: String,
    pub used_model: String,
    pub fallback_reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LoginSessionInfo {
    pub login_id: Uuid,
    pub engine_id: String,
    pub engine_name: String,
    pub url: Option<String>,
    pub code: Option<String>,
    pub asks_code: bool,
    pub status: String,
}

#[derive(Debug, Error)]
pub enum EngineError {
    #[error("unknown engine '{0}'")]
    UnknownEngine(String),
    #[error("{engine_name} is not signed in or missing credentials: {hint}")]
    NotSignedIn {
        engine_id: String,
        engine_name: String,
        hint: String,
    },
    #[error("{engine_name} CLI program '{program}' is not installed ({hint})")]
    NotInstalled {
        engine_id: String,
        engine_name: String,
        program: String,
        hint: String,
    },
    #[error("rate limited by {engine_id}: {detail}")]
    RateLimited { engine_id: String, detail: String },
    #[error("provider unavailable ({engine_id}): {detail}")]
    Unavailable { engine_id: String, detail: String },
    #[error("turn cancelled by user")]
    Cancelled,
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}

impl EngineError {
    pub fn is_fallback_eligible(&self) -> bool {
        matches!(
            self,
            Self::RateLimited { .. } | Self::Unavailable { .. }
        )
    }
}

struct StaticEngine {
    id: &'static str,
    name: &'static str,
    group: EngineGroup,
    protocol: EngineProtocol,
    base_url: &'static str,
    key_env: &'static str,
    needs_key: bool,
    key_page: &'static str,
    program: &'static str,
    install_hint: &'static str,
    sign_in_hint: &'static str,
    sign_in_with: Option<&'static str>,
    cli_login_args: &'static [&'static str],
    default_model: &'static str,
    models: &'static [(&'static str, &'static str)],
}

const CATALOG: &[StaticEngine] = &[
    // --- 1. Signed in with an account (CLI / Agent Programs) ---
    StaticEngine {
        id: "claude",
        name: "Claude Code",
        group: EngineGroup::Account,
        protocol: EngineProtocol::ClaudeCli,
        base_url: "",
        key_env: "",
        needs_key: false,
        key_page: "https://claude.com/product/claude-code",
        program: "claude",
        install_hint: "curl -fsSL https://claude.ai/install.sh | bash",
        sign_in_hint: "Click Sign in with Claude (or run `claude auth login`)",
        sign_in_with: Some("Claude"),
        cli_login_args: &["auth", "login"],
        default_model: "",
        models: &[
            ("", "Default"),
            ("fable", "Fable"),
            ("opus", "Opus"),
            ("sonnet", "Sonnet"),
            ("haiku", "Haiku"),
        ],
    },
    StaticEngine {
        id: "codex",
        name: "Codex",
        group: EngineGroup::Account,
        protocol: EngineProtocol::CodexCli,
        base_url: "",
        key_env: "",
        needs_key: false,
        key_page: "https://chatgpt.com/codex",
        program: "codex",
        install_hint: "npm install -g @openai/codex",
        sign_in_hint: "Click Sign in with OpenAI (or run `codex login`)",
        sign_in_with: Some("OpenAI"),
        cli_login_args: &["login"],
        default_model: "",
        models: &[("", "Default"), ("gpt-6.3-astra", "GPT-6.3 Astra"), ("astra", "Astra")],
    },
    StaticEngine {
        id: "chatgpt",
        name: "ChatGPT plan",
        group: EngineGroup::Account,
        protocol: EngineProtocol::CodexCli,
        base_url: "",
        key_env: "",
        needs_key: false,
        key_page: "https://chatgpt.com",
        program: "codex",
        install_hint: "npm install -g @openai/codex",
        sign_in_hint: "Sign in with ChatGPT (`codex login`)",
        sign_in_with: Some("ChatGPT"),
        cli_login_args: &["login"],
        default_model: "",
        models: &[("", "Default")],
    },
    StaticEngine {
        id: "antigravity",
        name: "Antigravity",
        group: EngineGroup::Account,
        protocol: EngineProtocol::AcpAgent,
        base_url: "",
        key_env: "",
        needs_key: false,
        key_page: "https://antigravity.google/docs/ide/extensions",
        program: "antigravity",
        install_hint: "Install Antigravity CLI",
        sign_in_hint: "Click Sign in with Google (`antigravity --login`)",
        sign_in_with: Some("Google"),
        cli_login_args: &["--login"],
        default_model: "",
        models: &[
            ("", "Default"),
            ("gemini-4-neon", "Gemini 4 Neon"),
            ("gemini-4-hydrogen", "Gemini 4 Hydrogen"),
        ],
    },
    StaticEngine {
        id: "grok-cli",
        name: "Grok CLI",
        group: EngineGroup::Account,
        protocol: EngineProtocol::AcpAgent,
        base_url: "",
        key_env: "",
        needs_key: false,
        key_page: "https://x.ai/cli",
        program: "grok",
        install_hint: "curl -fsSL https://x.ai/cli/install.sh | bash",
        sign_in_hint: "Click Sign in with xAI (`grok login`)",
        sign_in_with: Some("xAI"),
        cli_login_args: &["login"],
        default_model: "",
        models: &[("", "Default"), ("grok-4.7", "Grok 4.7")],
    },
    StaticEngine {
        id: "copilot",
        name: "GitHub Copilot",
        group: EngineGroup::Account,
        protocol: EngineProtocol::AcpAgent,
        base_url: "",
        key_env: "",
        needs_key: false,
        key_page: "https://docs.github.com/en/copilot/reference/acp-server",
        program: "copilot",
        install_hint: "npm install -g @github/copilot",
        sign_in_hint: "copilot login",
        sign_in_with: Some("GitHub"),
        cli_login_args: &["login"],
        default_model: "",
        models: &[("", "Default")],
    },
    StaticEngine {
        id: "cursor",
        name: "Cursor",
        group: EngineGroup::Account,
        protocol: EngineProtocol::AcpAgent,
        base_url: "",
        key_env: "",
        needs_key: false,
        key_page: "https://cursor.com/docs/cli/installation",
        program: "cursor-agent",
        install_hint: "curl https://cursor.com/install -fsS | bash",
        sign_in_hint: "cursor-agent login",
        sign_in_with: Some("Cursor"),
        cli_login_args: &["login"],
        default_model: "",
        models: &[("", "Default")],
    },
    StaticEngine {
        id: "opencode",
        name: "OpenCode",
        group: EngineGroup::Account,
        protocol: EngineProtocol::AcpAgent,
        base_url: "",
        key_env: "",
        needs_key: false,
        key_page: "https://opencode.ai/docs/",
        program: "opencode",
        install_hint: "npm install -g opencode-ai",
        sign_in_hint: "opencode auth login",
        sign_in_with: None,
        cli_login_args: &["auth", "login"],
        default_model: "",
        models: &[("", "Default")],
    },
    StaticEngine {
        id: "qwen",
        name: "Qwen Code",
        group: EngineGroup::Account,
        protocol: EngineProtocol::AcpAgent,
        base_url: "",
        key_env: "",
        needs_key: false,
        key_page: "https://qwenlm.github.io/qwen-code-docs/",
        program: "qwen",
        install_hint: "npm install -g @qwen-code/qwen-code",
        sign_in_hint: "qwen",
        sign_in_with: None,
        cli_login_args: &[],
        default_model: "",
        models: &[("", "Default")],
    },
    StaticEngine {
        id: "kimi",
        name: "Kimi Code",
        group: EngineGroup::Account,
        protocol: EngineProtocol::AcpAgent,
        base_url: "",
        key_env: "",
        needs_key: false,
        key_page: "https://moonshotai.github.io/kimi-code/",
        program: "kimi",
        install_hint: "curl -fsSL https://code.kimi.com/kimi-code/install.sh | bash",
        sign_in_hint: "kimi login",
        sign_in_with: Some("Kimi"),
        cli_login_args: &["login"],
        default_model: "",
        models: &[("", "Default")],
    },
    StaticEngine {
        id: "droid",
        name: "Droid (Factory)",
        group: EngineGroup::Account,
        protocol: EngineProtocol::AcpAgent,
        base_url: "",
        key_env: "",
        needs_key: false,
        key_page: "https://docs.factory.ai/droid-cli/quickstart",
        program: "droid",
        install_hint: "curl -fsSL https://app.factory.ai/cli | sh",
        sign_in_hint: "droid",
        sign_in_with: None,
        cli_login_args: &[],
        default_model: "",
        models: &[("", "Default")],
    },
    StaticEngine {
        id: "cline",
        name: "Cline",
        group: EngineGroup::Account,
        protocol: EngineProtocol::AcpAgent,
        base_url: "",
        key_env: "",
        needs_key: false,
        key_page: "https://docs.cline.bot/usage/acp",
        program: "cline",
        install_hint: "npm install -g cline",
        sign_in_hint: "cline auth",
        sign_in_with: None,
        cli_login_args: &["auth"],
        default_model: "",
        models: &[("", "Default")],
    },
    StaticEngine {
        id: "kiro",
        name: "Kiro",
        group: EngineGroup::Account,
        protocol: EngineProtocol::AcpAgent,
        base_url: "",
        key_env: "",
        needs_key: false,
        key_page: "https://kiro.dev/docs/getting-started/installation/",
        program: "kiro-cli",
        install_hint: "curl -fsSL https://cli.kiro.dev/install | bash",
        sign_in_hint: "kiro-cli login",
        sign_in_with: Some("Kiro"),
        cli_login_args: &["login"],
        default_model: "",
        models: &[("", "Default")],
    },
    StaticEngine {
        id: "hermes",
        name: "Hermes",
        group: EngineGroup::Account,
        protocol: EngineProtocol::AcpAgent,
        base_url: "",
        key_env: "",
        needs_key: false,
        key_page: "https://hermes-agent.nousresearch.com/docs/",
        program: "hermes",
        install_hint: "curl -fsSL https://hermes-agent.nousresearch.com/install.sh | bash",
        sign_in_hint: "hermes setup",
        sign_in_with: None,
        cli_login_args: &[],
        default_model: "",
        models: &[("", "Default")],
    },
    StaticEngine {
        id: "deepseek-harness",
        name: "DeepSeek Harness",
        group: EngineGroup::Account,
        protocol: EngineProtocol::AcpAgent,
        base_url: "",
        key_env: "",
        needs_key: false,
        key_page: "https://github.com/deepseek-ai/deepseek-harness",
        program: "dsh",
        install_hint: "npm install -g @deepseek-ai/dsh",
        sign_in_hint: "dsh",
        sign_in_with: None,
        cli_login_args: &[],
        default_model: "",
        models: &[("", "Default")],
    },
    StaticEngine {
        id: "muse-code",
        name: "Muse Code (Meta)",
        group: EngineGroup::Account,
        protocol: EngineProtocol::AcpAgent,
        base_url: "",
        key_env: "",
        needs_key: false,
        key_page: "https://dev.meta.ai/docs/muse-code",
        program: "muse",
        install_hint: "Install Muse Code CLI",
        sign_in_hint: "muse login",
        sign_in_with: Some("Meta"),
        cli_login_args: &["login"],
        default_model: "",
        models: &[("", "Default")],
    },
    StaticEngine {
        id: "pi",
        name: "Pi",
        group: EngineGroup::Account,
        protocol: EngineProtocol::AcpAgent,
        base_url: "",
        key_env: "",
        needs_key: false,
        key_page: "https://github.com/earendil-works/pi",
        program: "pi",
        install_hint: "npm install -g @earendil-works/pi-coding-agent",
        sign_in_hint: "pi auth login <provider>",
        sign_in_with: None,
        cli_login_args: &[],
        default_model: "",
        models: &[("", "Default")],
    },
    StaticEngine {
        id: "omp",
        name: "OMP",
        group: EngineGroup::Account,
        protocol: EngineProtocol::AcpAgent,
        base_url: "",
        key_env: "",
        needs_key: false,
        key_page: "https://omp.sh",
        program: "omp",
        install_hint: "npm install -g @oh-my-pi/pi-coding-agent",
        sign_in_hint: "omp login",
        sign_in_with: None,
        cli_login_args: &["login"],
        default_model: "",
        models: &[("", "Default")],
    },
    StaticEngine {
        id: "command-code",
        name: "Command Code",
        group: EngineGroup::Account,
        protocol: EngineProtocol::AcpAgent,
        base_url: "",
        key_env: "",
        needs_key: false,
        key_page: "https://commandcode.ai/docs/acp",
        program: "command-code",
        install_hint: "npm install -g command-code",
        sign_in_hint: "cmd login",
        sign_in_with: None,
        cli_login_args: &["login"],
        default_model: "",
        models: &[("", "Default")],
    },
    // --- 2. API keys (10 Cloud APIs) ---
    StaticEngine {
        id: "anthropic",
        name: "Claude API",
        group: EngineGroup::Api,
        protocol: EngineProtocol::AnthropicApi,
        base_url: "https://api.anthropic.com/v1",
        key_env: "ANTHROPIC_API_KEY",
        needs_key: true,
        key_page: "https://platform.claude.com/settings/keys",
        program: "",
        install_hint: "",
        sign_in_hint: "Add ANTHROPIC_API_KEY in Settings",
        sign_in_with: None,
        cli_login_args: &[],
        default_model: "claude-sonnet-5-5",
        models: &[
            ("claude-sonnet-5-5", "Claude Sonnet 5.5"),
            ("claude-opus-5-5", "Claude Opus 5.5"),
            ("claude-haiku-5-5", "Claude Haiku 5.5"),
        ],
    },
    StaticEngine {
        id: "openai",
        name: "OpenAI API",
        group: EngineGroup::Api,
        protocol: EngineProtocol::OpenAiCompatApi,
        base_url: "https://api.openai.com/v1",
        key_env: "OPENAI_API_KEY",
        needs_key: true,
        key_page: "https://platform.openai.com/api-keys",
        program: "",
        install_hint: "",
        sign_in_hint: "Add OPENAI_API_KEY in Settings",
        sign_in_with: None,
        cli_login_args: &[],
        default_model: "gpt-5",
        models: &[("gpt-5", "GPT-5"), ("gpt-5-mini", "GPT-5 mini")],
    },
    StaticEngine {
        id: "google",
        name: "Gemini API",
        group: EngineGroup::Api,
        protocol: EngineProtocol::OpenAiCompatApi,
        base_url: "https://generativelanguage.googleapis.com/v1beta/openai",
        key_env: "GEMINI_API_KEY",
        needs_key: true,
        key_page: "https://aistudio.google.com/apikey",
        program: "",
        install_hint: "",
        sign_in_hint: "Add GEMINI_API_KEY in Settings",
        sign_in_with: None,
        cli_login_args: &[],
        default_model: "gemini-3.6-flash",
        models: &[
            ("gemini-3.6-flash", "Gemini 3.6 Flash"),
            ("gemini-4-argon", "Gemini 4 Argon"),
        ],
    },
    StaticEngine {
        id: "xai",
        name: "Grok API",
        group: EngineGroup::Api,
        protocol: EngineProtocol::OpenAiCompatApi,
        base_url: "https://api.x.ai/v1",
        key_env: "XAI_API_KEY",
        needs_key: true,
        key_page: "https://console.x.ai",
        program: "",
        install_hint: "",
        sign_in_hint: "Add XAI_API_KEY in Settings",
        sign_in_with: None,
        cli_login_args: &[],
        default_model: "grok-4.7",
        models: &[
            ("grok-4.7", "Grok 4.7"),
            ("grok-4", "Grok 4"),
            ("grok-4-fast", "Grok 4 Fast"),
            ("grok-3-mini", "Grok 3 Mini"),
        ],
    },
    StaticEngine {
        id: "groq",
        name: "Groq API",
        group: EngineGroup::Api,
        protocol: EngineProtocol::OpenAiCompatApi,
        base_url: "https://api.groq.com/openai/v1",
        key_env: "GROQ_API_KEY",
        needs_key: true,
        key_page: "https://console.groq.com/keys",
        program: "",
        install_hint: "",
        sign_in_hint: "Add GROQ_API_KEY in Settings",
        sign_in_with: None,
        cli_login_args: &[],
        default_model: "openai/gpt-oss-120b",
        models: &[
            ("openai/gpt-oss-120b", "GPT OSS 120B"),
            ("openai/gpt-oss-20b", "GPT OSS 20B"),
        ],
    },
    StaticEngine {
        id: "mistral",
        name: "Mistral API",
        group: EngineGroup::Api,
        protocol: EngineProtocol::OpenAiCompatApi,
        base_url: "https://api.mistral.ai/v1",
        key_env: "MISTRAL_API_KEY",
        needs_key: true,
        key_page: "https://console.mistral.ai/api-keys",
        program: "",
        install_hint: "",
        sign_in_hint: "Add MISTRAL_API_KEY in Settings",
        sign_in_with: None,
        cli_login_args: &[],
        default_model: "mistral-large-latest",
        models: &[
            ("mistral-large-latest", "Mistral Large"),
            ("mistral-small-latest", "Mistral Small"),
        ],
    },
    StaticEngine {
        id: "cerebras",
        name: "Cerebras API",
        group: EngineGroup::Api,
        protocol: EngineProtocol::OpenAiCompatApi,
        base_url: "https://api.cerebras.ai/v1",
        key_env: "CEREBRAS_API_KEY",
        needs_key: true,
        key_page: "https://cloud.cerebras.ai",
        program: "",
        install_hint: "",
        sign_in_hint: "Add CEREBRAS_API_KEY in Settings",
        sign_in_with: None,
        cli_login_args: &[],
        default_model: "gpt-oss-120b",
        models: &[("gpt-oss-120b", "GPT OSS 120B")],
    },
    StaticEngine {
        id: "deepseek",
        name: "DeepSeek API",
        group: EngineGroup::Api,
        protocol: EngineProtocol::OpenAiCompatApi,
        base_url: "https://api.deepseek.com/v1",
        key_env: "DEEPSEEK_API_KEY",
        needs_key: true,
        key_page: "https://platform.deepseek.com/api_keys",
        program: "",
        install_hint: "",
        sign_in_hint: "Add DEEPSEEK_API_KEY in Settings",
        sign_in_with: None,
        cli_login_args: &[],
        default_model: "deepseek-chat",
        models: &[
            ("deepseek-chat", "DeepSeek Chat"),
            ("deepseek-reasoner", "DeepSeek Reasoner"),
        ],
    },
    StaticEngine {
        id: "openrouter",
        name: "OpenRouter API",
        group: EngineGroup::Api,
        protocol: EngineProtocol::OpenAiCompatApi,
        base_url: "https://openrouter.ai/api/v1",
        key_env: "OPENROUTER_API_KEY",
        needs_key: true,
        key_page: "https://openrouter.ai/keys",
        program: "",
        install_hint: "",
        sign_in_hint: "Add OPENROUTER_API_KEY in Settings",
        sign_in_with: None,
        cli_login_args: &[],
        default_model: "meta-llama/llama-3.3-70b-instruct",
        models: &[("meta-llama/llama-3.3-70b-instruct", "Llama 3.3 70B")],
    },
    StaticEngine {
        id: "minimax",
        name: "MiniMax API",
        group: EngineGroup::Api,
        protocol: EngineProtocol::OpenAiCompatApi,
        base_url: "https://api.minimax.io/v1",
        key_env: "MINIMAX_API_KEY",
        needs_key: true,
        key_page: "https://platform.minimax.io",
        program: "",
        install_hint: "",
        sign_in_hint: "Add MINIMAX_API_KEY in Settings",
        sign_in_with: None,
        cli_login_args: &[],
        default_model: "MiniMax-M3",
        models: &[("MiniMax-M3", "MiniMax M3"), ("MiniMax-M2.7", "MiniMax M2.7")],
    },
    // --- 3. On this computer (Local Models) ---
    StaticEngine {
        id: "ollama",
        name: "Ollama",
        group: EngineGroup::Local,
        protocol: EngineProtocol::OllamaNative,
        base_url: "http://127.0.0.1:11434",
        key_env: "",
        needs_key: false,
        key_page: "https://ollama.com/download",
        program: "ollama",
        install_hint: "curl -fsSL https://ollama.com/install.sh | sh",
        sign_in_hint: "Runs locally on this PC",
        sign_in_with: None,
        cli_login_args: &[],
        default_model: "llama3.1:8b",
        models: &[("llama3.1:8b", "Llama 3.1 8B")],
    },
    StaticEngine {
        id: "lmstudio",
        name: "LM Studio",
        group: EngineGroup::Local,
        protocol: EngineProtocol::LmStudioApi,
        base_url: "http://127.0.0.1:1234/v1",
        key_env: "",
        needs_key: false,
        key_page: "https://lmstudio.ai",
        program: "",
        install_hint: "Download LM Studio",
        sign_in_hint: "Start LM Studio Local Server",
        sign_in_with: None,
        cli_login_args: &[],
        default_model: "local-model",
        models: &[("local-model", "Loaded Local Model")],
    },
];

/// Private `0600` Home-PC API key store (never written to SQLite, logs, or SSE).
pub struct SecretKeyStore {
    path: PathBuf,
    keys: Mutex<BTreeMap<String, String>>,
}

impl std::fmt::Debug for SecretKeyStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let count = self.keys.lock().unwrap().len();
        f.debug_struct("SecretKeyStore")
            .field("path", &self.path)
            .field("configured_count", &count)
            .finish()
    }
}

impl SecretKeyStore {
    pub fn open(home_dir: &Path) -> Self {
        let path = home_dir.join("secrets").join("api_keys.json");
        let loaded = std::fs::read_to_string(&path)
            .ok()
            .and_then(|s| serde_json::from_str::<BTreeMap<String, String>>(&s).ok())
            .unwrap_or_default();
        Self {
            path,
            keys: Mutex::new(loaded),
        }
    }

    pub fn set_key(&self, engine_id: &str, secret: &str) -> Result<String, EngineError> {
        let trimmed = secret.trim();
        if trimmed.is_empty() {
            return Err(EngineError::NotSignedIn {
                engine_id: engine_id.into(),
                engine_name: engine_id.into(),
                hint: "API key cannot be empty".into(),
            });
        }
        let mut guard = self.keys.lock().unwrap();
        guard.insert(engine_id.to_string(), trimmed.to_string());
        self.flush_locked(&guard)?;
        Ok(mask_last4(trimmed))
    }

    pub fn clear_key(&self, engine_id: &str) -> Result<(), EngineError> {
        let mut guard = self.keys.lock().unwrap();
        guard.remove(engine_id);
        self.flush_locked(&guard)?;
        Ok(())
    }

    pub fn resolve_key(&self, engine_id: &str, env_var: &str) -> Option<String> {
        if let Some(k) = self.keys.lock().unwrap().get(engine_id)
            && !k.trim().is_empty()
        {
            return Some(k.clone());
        }
        if !env_var.is_empty()
            && let Ok(v) = std::env::var(env_var)
            && !v.trim().is_empty()
        {
            return Some(v);
        }
        None
    }

    pub fn last4(&self, engine_id: &str, env_var: &str) -> Option<String> {
        self.resolve_key(engine_id, env_var)
            .map(|k| mask_last4(&k))
    }

    fn flush_locked(&self, map: &BTreeMap<String, String>) -> Result<(), EngineError> {
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700));
            }
        }
        let body = serde_json::to_vec_pretty(map)
            .map_err(|e| std::io::Error::other(e.to_string()))?;
        std::fs::write(&self.path, body)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&self.path, std::fs::Permissions::from_mode(0o600));
        }
        Ok(())
    }
}

fn mask_last4(secret: &str) -> String {
    let chars: Vec<char> = secret.chars().collect();
    if chars.len() <= 4 {
        "••••".to_string()
    } else {
        let tail: String = chars[chars.len() - 4..].iter().collect();
        format!("••••{tail}")
    }
}

struct ActiveLogin {
    info: LoginSessionInfo,
    stdin: Option<tokio::process::ChildStdin>,
}

/// Unified Catbot V2 AI Engine Hub covering all 31 V1 engines + 0600 key store + CLI sign-in.
pub struct EngineHub {
    home_dir: PathBuf,
    secrets: Arc<SecretKeyStore>,
    http: reqwest::Client,
    url_overrides: Mutex<BTreeMap<String, String>>,
    logins: Arc<Mutex<BTreeMap<Uuid, ActiveLogin>>>,
}

impl EngineHub {
    pub fn new(home_dir: PathBuf) -> Self {
        let secrets = Arc::new(SecretKeyStore::open(&home_dir));
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            home_dir,
            secrets,
            http,
            url_overrides: Mutex::new(BTreeMap::new()),
            logins: Arc::new(Mutex::new(BTreeMap::new())),
        }
    }

    pub fn set_url_override(&self, engine_id: &str, base_url: String) {
        self.url_overrides
            .lock()
            .unwrap()
            .insert(engine_id.to_string(), base_url);
    }

    pub fn set_api_key(&self, engine_id: &str, key: &str) -> Result<String, EngineError> {
        let _ = find_static(engine_id)?;
        self.secrets.set_key(engine_id, key)
    }

    pub fn clear_api_key(&self, engine_id: &str) -> Result<(), EngineError> {
        let _ = find_static(engine_id)?;
        self.secrets.clear_key(engine_id)
    }

    /// Returns all 31 V1 engines grouped under Moo's 3 headings, sorted with ready engines first.
    pub fn list_engines(&self, local_ollama_models: &[String]) -> Vec<EngineDescriptor> {
        let mut items: Vec<EngineDescriptor> = CATALOG
            .iter()
            .map(|e| self.describe(e, local_ollama_models))
            .collect();
        // Sort by group (Account, Api, Local), then ready first, keeping catalog order within tier.
        items.sort_by_key(|d| {
            let g = match d.group {
                EngineGroup::Account => 0,
                EngineGroup::Api => 1,
                EngineGroup::Local => 2,
            };
            (g, !d.ready, !d.installed)
        });
        items
    }

    pub fn describe_engine(
        &self,
        engine_id: &str,
        local_ollama_models: &[String],
    ) -> Result<EngineDescriptor, EngineError> {
        let e = find_static(engine_id)?;
        Ok(self.describe(e, local_ollama_models))
    }

    fn describe(&self, e: &StaticEngine, local_ollama_models: &[String]) -> EngineDescriptor {
        let key_last4 = if e.needs_key {
            self.secrets.last4(e.id, e.key_env)
        } else {
            None
        };
        let found_bin = if !e.program.is_empty() {
            find_program_for_engine(e.id, e.program, &self.home_dir)
        } else {
            None
        };
        let (installed, ready, status_note) = match e.group {
            EngineGroup::Api => {
                let has = key_last4.is_some();
                (
                    true,
                    has,
                    if has {
                        format!("API key ready ({})", key_last4.as_deref().unwrap_or("••••"))
                    } else {
                        e.sign_in_hint.to_string()
                    },
                )
            }
            EngineGroup::Local => {
                if e.id == "ollama" {
                    let has_models = !local_ollama_models.is_empty();
                    let inst = found_bin.is_some() || has_models;
                    (
                        inst,
                        has_models,
                        if has_models {
                            format!("{} local model(s) ready", local_ollama_models.len())
                        } else if inst {
                            "Ollama installed (start ollama serve)".into()
                        } else {
                            e.install_hint.into()
                        },
                    )
                } else {
                    (false, false, e.sign_in_hint.into())
                }
            }
            EngineGroup::Account => {
                let inst = found_bin.is_some();
                let signed = inst && probe_account_signed_in(e.id, &self.home_dir);
                let note = if signed {
                    format!("Installed & ready ({})", found_bin.unwrap().display())
                } else if inst {
                    e.sign_in_hint.to_string()
                } else {
                    format!("Not installed ({})", e.install_hint)
                };
                (inst, signed, note)
            }
        };

        let models = if e.id == "ollama" && !local_ollama_models.is_empty() {
            local_ollama_models
                .iter()
                .map(|m| ModelChoice {
                    id: m.clone(),
                    label: m.clone(),
                })
                .collect()
        } else {
            e.models
                .iter()
                .map(|(id, label)| ModelChoice {
                    id: (*id).to_string(),
                    label: (*label).to_string(),
                })
                .collect()
        };

        EngineDescriptor {
            id: e.id.into(),
            name: e.name.into(),
            group: e.group,
            group_heading: e.group.heading().into(),
            protocol: e.protocol,
            base_url: self.effective_base_url(e),
            key_env: e.key_env.into(),
            needs_key: e.needs_key,
            key_page: e.key_page.into(),
            program: e.program.into(),
            install_hint: e.install_hint.into(),
            sign_in_hint: e.sign_in_hint.into(),
            sign_in_with: e.sign_in_with.map(str::to_string),
            default_model: e.default_model.into(),
            models,
            installed,
            ready,
            key_last4,
            status_note,
        }
    }

    fn effective_base_url(&self, e: &StaticEngine) -> String {
        if let Some(ov) = self.url_overrides.lock().unwrap().get(e.id) {
            return ov.clone();
        }
        let env_key = format!(
            "CATBOT_ENGINE_URL_{}",
            e.id.to_ascii_uppercase().replace('-', "_")
        );
        if let Ok(v) = std::env::var(&env_key)
            && !v.trim().is_empty()
        {
            return v;
        }
        e.base_url.to_string()
    }

    /// Starts one-button CLI sign-in (opens auth URL cleanly when printed, never requires terminal).
    pub async fn start_cli_login(&self, engine_id: &str) -> Result<LoginSessionInfo, EngineError> {
        let e = find_static(engine_id)?;
        if e.group != EngineGroup::Account || e.cli_login_args.is_empty() {
            return Err(EngineError::NotSignedIn {
                engine_id: e.id.into(),
                engine_name: e.name.into(),
                hint: e.sign_in_hint.into(),
            });
        }
        let bin = find_program_for_engine(e.id, e.program, &self.home_dir).ok_or_else(|| {
            EngineError::NotInstalled {
                engine_id: e.id.into(),
                engine_name: e.name.into(),
                program: e.program.into(),
                hint: e.install_hint.into(),
            }
        })?;

        let mut cmd = Command::new(&bin);
        cmd.args(e.cli_login_args)
            .env("PATH", augmented_tool_path())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if e.id == "antigravity" {
            let prof = self.home_dir.join("agents/antigravity/profile");
            let _ = std::fs::create_dir_all(&prof);
            cmd.args(["--gemini-dir", &prof.display().to_string()]);
            cmd.env_remove("DISPLAY").env_remove("WAYLAND_DISPLAY");
        }
        let mut child = cmd.spawn()?;
        let stdin = child.stdin.take();
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();

        let login_id = Uuid::new_v4();
        let mut info = LoginSessionInfo {
            login_id,
            engine_id: e.id.into(),
            engine_name: e.name.into(),
            url: None,
            code: None,
            asks_code: false,
            status: "waiting_for_browser".into(),
        };

        // Read initial lines (up to 4s) to capture sign-in URL and optional device code.
        let (tx, mut rx) = tokio::sync::mpsc::channel::<String>(32);
        if let Some(out) = stdout {
            let tx1 = tx.clone();
            tokio::spawn(async move {
                let mut lines = BufReader::new(out).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    let _ = tx1.send(line).await;
                }
            });
        }
        if let Some(err) = stderr {
            let tx2 = tx.clone();
            tokio::spawn(async move {
                let mut lines = BufReader::new(err).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    let _ = tx2.send(line).await;
                }
            });
        }
        drop(tx);

        let deadline = tokio::time::Instant::now() + Duration::from_secs(4);
        while tokio::time::Instant::now() < deadline {
            match tokio::time::timeout(Duration::from_millis(400), rx.recv()).await {
                Ok(Some(line)) => {
                    if info.url.is_none()
                        && let Some(u) = extract_https_url(&line)
                    {
                        info.url = Some(u.clone());
                        open_https_in_browser(&u);
                    }
                    let lower = line.to_ascii_lowercase();
                    if lower.contains("paste the code") || lower.contains("paste code") {
                        info.asks_code = true;
                    }
                    if info.code.is_none()
                        && let Some(c) = extract_device_code(&line)
                    {
                        info.code = Some(c);
                    }
                    if info.url.is_some() && (info.asks_code || info.code.is_some()) {
                        break;
                    }
                }
                _ => break,
            }
        }

        self.logins.lock().unwrap().insert(
            login_id,
            ActiveLogin {
                info: info.clone(),
                stdin,
            },
        );

        let logins_bg = Arc::clone(&self.logins);
        let engine_owned = e.id.to_string();
        let home_owned = self.home_dir.clone();
        tokio::spawn(async move {
            let status = child.wait().await;
            let ok = status.map(|s| s.success()).unwrap_or(false);
            if ok {
                let note_dir = home_owned.join("agents").join(&engine_owned);
                let _ = std::fs::create_dir_all(&note_dir);
                let _ = std::fs::write(note_dir.join("signed-in"), "ok\n");
            }
            if let Some(entry) = logins_bg.lock().unwrap().get_mut(&login_id) {
                entry.info.status = if ok { "signed_in".into() } else { "failed".into() };
                entry.stdin = None;
            }
        });

        Ok(info)
    }

    pub async fn submit_login_code(&self, login_id: Uuid, code: &str) -> Result<(), EngineError> {
        let mut stdin = {
            let mut guard = self.logins.lock().unwrap();
            let entry = guard.get_mut(&login_id).ok_or_else(|| {
                EngineError::Unavailable {
                    engine_id: "login".into(),
                    detail: "unknown or finished login session".into(),
                }
            })?;
            entry.stdin.take()
        };
        if let Some(ref mut s) = stdin {
            s.write_all(format!("{}\n", code.trim()).as_bytes()).await?;
            s.flush().await?;
        }
        Ok(())
    }

    pub fn login_status(&self, login_id: Uuid) -> Option<LoginSessionInfo> {
        self.logins
            .lock()
            .unwrap()
            .get(&login_id)
            .map(|a| a.info.clone())
    }

    /// Runs a turn on the bot's primary engine, advancing through `fallbacks` in order ONLY on
    /// retryable errors/limits. A local bot with an empty `fallbacks` list NEVER contacts the cloud.
    pub async fn run_turn_with_fallbacks(
        &self,
        req: EngineTurnRequest,
        fallbacks: &[FallbackEntry],
        cancel_rx: watch::Receiver<bool>,
    ) -> Result<EngineTurnResult, EngineError> {
        let primary_engine = req.engine_id.clone();
        match self.run_single_engine(&req, cancel_rx.clone()).await {
            Ok(res) => Ok(res),
            Err(first_err) if first_err.is_fallback_eligible() && !fallbacks.is_empty() => {
                let reason = format!("{primary_engine}: {first_err}");
                let mut last_err = first_err;
                for fb in fallbacks {
                    if *cancel_rx.borrow() {
                        return Err(EngineError::Cancelled);
                    }
                    let mut fb_req = req.clone();
                    fb_req.engine_id = fb.engine.clone();
                    fb_req.model = fb.model.clone();
                    match self.run_single_engine(&fb_req, cancel_rx.clone()).await {
                        Ok(mut res) => {
                            res.fallback_reason = Some(reason);
                            return Ok(res);
                        }
                        Err(e) => {
                            last_err = e;
                        }
                    }
                }
                Err(last_err)
            }
            Err(err) => Err(err),
        }
    }

    /// Executes a single turn on one specific engine (Account CLI, Cloud API, or Local).
    pub async fn run_single_engine(
        &self,
        req: &EngineTurnRequest,
        mut cancel_rx: watch::Receiver<bool>,
    ) -> Result<EngineTurnResult, EngineError> {
        if *cancel_rx.borrow() {
            return Err(EngineError::Cancelled);
        }
        let engine = find_static(&req.engine_id)?;
        let model = req
            .model
            .as_deref()
            .filter(|m| !m.trim().is_empty())
            .unwrap_or(engine.default_model)
            .to_string();

        let fut = async {
            match engine.protocol {
                EngineProtocol::AnthropicApi => self.run_anthropic_api(engine, &model, req).await,
                EngineProtocol::OpenAiCompatApi | EngineProtocol::LmStudioApi => {
                    self.run_openai_compat_api(engine, &model, req).await
                }
                EngineProtocol::OllamaNative => self.run_ollama_native(engine, &model, req).await,
                EngineProtocol::ClaudeCli => self.run_claude_cli(engine, &model, req).await,
                EngineProtocol::CodexCli => self.run_codex_cli(engine, &model, req).await,
                EngineProtocol::AcpAgent => self.run_acp_agent(engine, &model, req).await,
            }
        };

        tokio::select! {
            res = fut => res,
            _ = async {
                while !*cancel_rx.borrow() {
                    if cancel_rx.changed().await.is_err() {
                        std::future::pending::<()>().await;
                    }
                }
            } => Err(EngineError::Cancelled),
        }
    }

    async fn run_anthropic_api(
        &self,
        engine: &StaticEngine,
        model: &str,
        req: &EngineTurnRequest,
    ) -> Result<EngineTurnResult, EngineError> {
        let key = self
            .secrets
            .resolve_key(engine.id, engine.key_env)
            .ok_or_else(|| EngineError::NotSignedIn {
                engine_id: engine.id.into(),
                engine_name: engine.name.into(),
                hint: engine.sign_in_hint.into(),
            })?;
        let base = self.effective_base_url(engine);
        let url = format!("{}/messages", base.trim_end_matches('/'));

        let msgs: Vec<Value> = req
            .messages
            .iter()
            .filter(|m| m.role != "system")
            .map(|m| {
                json!({
                    "role": if m.role == "assistant" { "assistant" } else { "user" },
                    "content": m.content,
                })
            })
            .collect();

        let mut body = json!({
            "model": model,
            "max_tokens": req.max_tokens.max(1024),
            "system": req.system_prompt,
            "messages": msgs,
        });
        if !req.tools.is_empty() {
            let tools: Vec<Value> = req
                .tools
                .iter()
                .map(|t| {
                    json!({
                        "name": t.name,
                        "description": t.description,
                        "input_schema": t.parameters,
                    })
                })
                .collect();
            body["tools"] = Value::Array(tools);
        }

        let resp = self
            .http
            .post(&url)
            .header("x-api-key", &key)
            .header("anthropic-version", ANTHROPIC_VERSION)
            .json(&body)
            .send()
            .await
            .map_err(|e| EngineError::Unavailable {
                engine_id: engine.id.into(),
                detail: sanitize_error(&e.to_string(), &key),
            })?;

        let status = resp.status().as_u16();
        let raw = resp.text().await.unwrap_or_default();
        if status == 401 || status == 403 {
            return Err(EngineError::NotSignedIn {
                engine_id: engine.id.into(),
                engine_name: engine.name.into(),
                hint: "API key rejected — update it in Settings".into(),
            });
        }
        if status == 429 {
            return Err(EngineError::RateLimited {
                engine_id: engine.id.into(),
                detail: sanitize_error(&raw, &key),
            });
        }
        if !(200..300).contains(&status) {
            return Err(EngineError::Unavailable {
                engine_id: engine.id.into(),
                detail: format!("HTTP {status}: {}", sanitize_error(&raw, &key)),
            });
        }

        let parsed: Value = serde_json::from_str(&raw).map_err(|e| EngineError::Unavailable {
            engine_id: engine.id.into(),
            detail: format!("invalid JSON: {e}"),
        })?;
        let mut text_parts = Vec::new();
        let mut tool_calls = Vec::new();
        if let Some(arr) = parsed["content"].as_array() {
            for block in arr {
                match block["type"].as_str() {
                    Some("text") => {
                        if let Some(t) = block["text"].as_str() {
                            text_parts.push(t.to_string());
                        }
                    }
                    Some("tool_use") => {
                        if let Some(name) = block["name"].as_str() {
                            tool_calls.push(NativeToolCall {
                                id: block["id"]
                                    .as_str()
                                    .unwrap_or("call")
                                    .to_string(),
                                name: name.to_string(),
                                arguments: block["input"].clone(),
                            });
                        }
                    }
                    _ => {}
                }
            }
        }
        let usage = TokenUsage {
            prompt_tokens: parsed["usage"]["input_tokens"].as_u64().unwrap_or(0) as u32,
            cached_prompt_tokens: parsed["usage"]["cache_read_input_tokens"]
                .as_u64()
                .unwrap_or(0) as u32,
            completion_tokens: parsed["usage"]["output_tokens"].as_u64().unwrap_or(0) as u32,
        };
        Ok(EngineTurnResult {
            text: text_parts.join("\n"),
            tool_calls,
            usage,
            used_engine_id: engine.id.into(),
            used_engine_name: engine.name.into(),
            used_model: model.to_string(),
            fallback_reason: None,
        })
    }

    async fn run_openai_compat_api(
        &self,
        engine: &StaticEngine,
        model: &str,
        req: &EngineTurnRequest,
    ) -> Result<EngineTurnResult, EngineError> {
        let key = if engine.needs_key {
            Some(
                self.secrets
                    .resolve_key(engine.id, engine.key_env)
                    .ok_or_else(|| EngineError::NotSignedIn {
                        engine_id: engine.id.into(),
                        engine_name: engine.name.into(),
                        hint: engine.sign_in_hint.into(),
                    })?,
            )
        } else {
            None
        };
        let base = self.effective_base_url(engine);
        let url = format!("{}/chat/completions", base.trim_end_matches('/'));

        let mut msgs = Vec::with_capacity(req.messages.len() + 1);
        if !req.system_prompt.trim().is_empty() {
            msgs.push(json!({ "role": "system", "content": req.system_prompt }));
        }
        for m in &req.messages {
            msgs.push(json!({
                "role": if m.role == "assistant" { "assistant" } else { "user" },
                "content": m.content,
            }));
        }

        let mut body = json!({
            "model": model,
            "messages": msgs,
            "max_tokens": req.max_tokens.max(1024),
        });
        if !req.tools.is_empty() {
            let tools: Vec<Value> = req
                .tools
                .iter()
                .map(|t| {
                    json!({
                        "type": "function",
                        "function": {
                            "name": t.name,
                            "description": t.description,
                            "parameters": t.parameters,
                        }
                    })
                })
                .collect();
            body["tools"] = Value::Array(tools);
        }

        let mut builder = self.http.post(&url).json(&body);
        if let Some(ref k) = key {
            builder = builder.bearer_auth(k);
        }
        let resp = builder.send().await.map_err(|e| EngineError::Unavailable {
            engine_id: engine.id.into(),
            detail: sanitize_error(&e.to_string(), key.as_deref().unwrap_or("")),
        })?;

        let status = resp.status().as_u16();
        let raw = resp.text().await.unwrap_or_default();
        let redact = key.as_deref().unwrap_or("");
        if status == 401 || status == 403 {
            return Err(EngineError::NotSignedIn {
                engine_id: engine.id.into(),
                engine_name: engine.name.into(),
                hint: "API key rejected — update it in Settings".into(),
            });
        }
        if status == 429 {
            return Err(EngineError::RateLimited {
                engine_id: engine.id.into(),
                detail: sanitize_error(&raw, redact),
            });
        }
        if !(200..300).contains(&status) {
            return Err(EngineError::Unavailable {
                engine_id: engine.id.into(),
                detail: format!("HTTP {status}: {}", sanitize_error(&raw, redact)),
            });
        }

        let parsed: Value = serde_json::from_str(&raw).map_err(|e| EngineError::Unavailable {
            engine_id: engine.id.into(),
            detail: format!("invalid JSON: {e}"),
        })?;
        let msg = &parsed["choices"][0]["message"];
        let text = msg["content"].as_str().unwrap_or("").to_string();
        let mut tool_calls = Vec::new();
        if let Some(calls) = msg["tool_calls"].as_array() {
            for tc in calls {
                let name = tc["function"]["name"].as_str().unwrap_or("").to_string();
                if name.is_empty() {
                    continue;
                }
                let args = match &tc["function"]["arguments"] {
                    Value::String(s) => serde_json::from_str(s).unwrap_or_else(|_| json!({})),
                    other => other.clone(),
                };
                tool_calls.push(NativeToolCall {
                    id: tc["id"].as_str().unwrap_or("call").to_string(),
                    name,
                    arguments: args,
                });
            }
        }
        let usage = TokenUsage {
            prompt_tokens: parsed["usage"]["prompt_tokens"].as_u64().unwrap_or(0) as u32,
            cached_prompt_tokens: parsed["usage"]["prompt_tokens_details"]["cached_tokens"]
                .as_u64()
                .unwrap_or(0) as u32,
            completion_tokens: parsed["usage"]["completion_tokens"].as_u64().unwrap_or(0) as u32,
        };
        Ok(EngineTurnResult {
            text,
            tool_calls,
            usage,
            used_engine_id: engine.id.into(),
            used_engine_name: engine.name.into(),
            used_model: model.to_string(),
            fallback_reason: None,
        })
    }

    async fn run_ollama_native(
        &self,
        engine: &StaticEngine,
        model: &str,
        req: &EngineTurnRequest,
    ) -> Result<EngineTurnResult, EngineError> {
        let base = self.effective_base_url(engine);
        let url = format!("{}/api/chat", base.trim_end_matches('/'));
        let mut msgs = Vec::with_capacity(req.messages.len() + 1);
        if !req.system_prompt.trim().is_empty() {
            msgs.push(json!({ "role": "system", "content": req.system_prompt }));
        }
        for m in &req.messages {
            msgs.push(json!({
                "role": if m.role == "assistant" { "assistant" } else { "user" },
                "content": m.content,
            }));
        }

        let mut body = json!({
            "model": model,
            "messages": msgs,
            "stream": false,
            "options": {
                "num_ctx": req.ollama_num_ctx.max(4096),
                "num_predict": req.max_tokens.max(1024),
            }
        });
        if !req.tools.is_empty() {
            let tools: Vec<Value> = req
                .tools
                .iter()
                .map(|t| {
                    json!({
                        "type": "function",
                        "function": {
                            "name": t.name,
                            "description": t.description,
                            "parameters": t.parameters,
                        }
                    })
                })
                .collect();
            body["tools"] = Value::Array(tools);
        }

        let resp = self
            .http
            .post(&url)
            .json(&body)
            .send()
            .await
            .map_err(|e| EngineError::Unavailable {
                engine_id: engine.id.into(),
                detail: format!("Ollama unreachable at {base}: {e}"),
            })?;
        let status = resp.status().as_u16();
        let raw = resp.text().await.unwrap_or_default();
        if !(200..300).contains(&status) {
            return Err(EngineError::Unavailable {
                engine_id: engine.id.into(),
                detail: format!("Ollama HTTP {status}: {raw}"),
            });
        }
        let parsed: Value = serde_json::from_str(&raw).map_err(|e| EngineError::Unavailable {
            engine_id: engine.id.into(),
            detail: format!("Ollama JSON error: {e}"),
        })?;
        let text = parsed["message"]["content"]
            .as_str()
            .unwrap_or("")
            .to_string();
        let mut tool_calls = Vec::new();
        if let Some(calls) = parsed["message"]["tool_calls"].as_array() {
            for (idx, tc) in calls.iter().enumerate() {
                let name = tc["function"]["name"].as_str().unwrap_or("").to_string();
                if name.is_empty() {
                    continue;
                }
                tool_calls.push(NativeToolCall {
                    id: format!("ollama-{idx}"),
                    name,
                    arguments: tc["function"]["arguments"].clone(),
                });
            }
        }
        let usage = TokenUsage {
            prompt_tokens: parsed["prompt_eval_count"].as_u64().unwrap_or(0) as u32,
            cached_prompt_tokens: 0,
            completion_tokens: parsed["eval_count"].as_u64().unwrap_or(0) as u32,
        };
        Ok(EngineTurnResult {
            text,
            tool_calls,
            usage,
            used_engine_id: engine.id.into(),
            used_engine_name: engine.name.into(),
            used_model: model.to_string(),
            fallback_reason: None,
        })
    }

    async fn run_claude_cli(
        &self,
        engine: &StaticEngine,
        model: &str,
        req: &EngineTurnRequest,
    ) -> Result<EngineTurnResult, EngineError> {
        let bin = find_program_for_engine(engine.id, engine.program, &self.home_dir).ok_or_else(
            || EngineError::NotInstalled {
                engine_id: engine.id.into(),
                engine_name: engine.name.into(),
                program: engine.program.into(),
                hint: engine.install_hint.into(),
            },
        )?;
        let prompt = format_conversation_prompt(&req.messages);
        let mut cmd = Command::new(&bin);
        cmd.args(["-p", &prompt, "--output-format", "json"]);
        if !model.is_empty() {
            cmd.args(["--model", model]);
        }
        if let Some(ref eff) = req.effort
            && !eff.trim().is_empty()
        {
            cmd.args(["--effort", eff.trim()]);
        }
        if !req.system_prompt.trim().is_empty() {
            cmd.args(["--append-system-prompt", &req.system_prompt]);
        }
        let perm = match req.approval_mode.as_str() {
            "bypassPermissions" => "bypassPermissions",
            "acceptEdits" => "acceptEdits",
            "plan" => "plan",
            _ => "default",
        };
        cmd.args(["--permission-mode", perm]);
        if req.workspace_dir.is_dir() {
            cmd.current_dir(&req.workspace_dir);
        }
        cmd.env("PATH", augmented_tool_path())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        let out = cmd.output().await?;
        let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();

        if !out.status.success() {
            let combined = format!("{stderr} {stdout}").to_ascii_lowercase();
            if combined.contains("not logged in")
                || combined.contains("sign in")
                || combined.contains("auth")
                || combined.contains("login")
            {
                return Err(EngineError::NotSignedIn {
                    engine_id: engine.id.into(),
                    engine_name: engine.name.into(),
                    hint: engine.sign_in_hint.into(),
                });
            }
            if combined.contains("rate limit") || combined.contains("429") || combined.contains("quota") {
                return Err(EngineError::RateLimited {
                    engine_id: engine.id.into(),
                    detail: if stderr.is_empty() { stdout } else { stderr },
                });
            }
            return Err(EngineError::Unavailable {
                engine_id: engine.id.into(),
                detail: if stderr.is_empty() { stdout } else { stderr },
            });
        }

        let (text, usage, used_model) = if let Ok(v) = serde_json::from_str::<Value>(&stdout) {
            let t = v["result"]
                .as_str()
                .or_else(|| v["text"].as_str())
                .unwrap_or(&stdout)
                .to_string();
            let u = TokenUsage {
                prompt_tokens: v["usage"]["input_tokens"].as_u64().unwrap_or(0) as u32,
                cached_prompt_tokens: v["usage"]["cache_read_input_tokens"]
                    .as_u64()
                    .unwrap_or(0) as u32,
                completion_tokens: v["usage"]["output_tokens"].as_u64().unwrap_or(0) as u32,
            };
            let m = v["model"]
                .as_str()
                .map(str::to_string)
                .unwrap_or_else(|| if model.is_empty() { "default".into() } else { model.into() });
            (t, u, m)
        } else {
            (
                stdout,
                TokenUsage {
                    prompt_tokens: 0,
                    cached_prompt_tokens: 0,
                    completion_tokens: 0,
                },
                if model.is_empty() { "default".into() } else { model.into() },
            )
        };

        Ok(EngineTurnResult {
            text,
            tool_calls: Vec::new(),
            usage,
            used_engine_id: engine.id.into(),
            used_engine_name: engine.name.into(),
            used_model,
            fallback_reason: None,
        })
    }

    async fn run_codex_cli(
        &self,
        engine: &StaticEngine,
        model: &str,
        req: &EngineTurnRequest,
    ) -> Result<EngineTurnResult, EngineError> {
        let bin = find_program_for_engine(engine.id, engine.program, &self.home_dir).ok_or_else(
            || EngineError::NotInstalled {
                engine_id: engine.id.into(),
                engine_name: engine.name.into(),
                program: engine.program.into(),
                hint: engine.install_hint.into(),
            },
        )?;
        let prompt = format!(
            "{}\n\n{}",
            req.system_prompt,
            format_conversation_prompt(&req.messages)
        );
        let mut cmd = Command::new(&bin);
        cmd.args(["exec", "--json", "--skip-git-repo-check"]);
        if !model.is_empty() {
            cmd.args(["-m", model]);
        }
        cmd.arg(&prompt);
        if req.workspace_dir.is_dir() {
            cmd.current_dir(&req.workspace_dir);
        }
        cmd.env("PATH", augmented_tool_path())
            .env_remove("OPENAI_API_KEY")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        let out = cmd.output().await?;
        let stdout = String::from_utf8_lossy(&out.stdout).to_string();
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        if !out.status.success() {
            let combined = format!("{stderr} {stdout}").to_ascii_lowercase();
            if combined.contains("login") || combined.contains("auth") || combined.contains("sign in") {
                return Err(EngineError::NotSignedIn {
                    engine_id: engine.id.into(),
                    engine_name: engine.name.into(),
                    hint: engine.sign_in_hint.into(),
                });
            }
            return Err(EngineError::Unavailable {
                engine_id: engine.id.into(),
                detail: if stderr.is_empty() { stdout } else { stderr },
            });
        }

        let mut parts = Vec::new();
        for line in stdout.lines() {
            if let Ok(v) = serde_json::from_str::<Value>(line)
                && let Some(txt) = v["item"]["text"]
                    .as_str()
                    .or_else(|| v["msg"]["message"].as_str())
                    .or_else(|| v["text"].as_str())
            {
                parts.push(txt.to_string());
            }
        }
        let text = if parts.is_empty() {
            stdout.trim().to_string()
        } else {
            parts.join("\n")
        };

        Ok(EngineTurnResult {
            text,
            tool_calls: Vec::new(),
            usage: TokenUsage {
                prompt_tokens: 0,
                cached_prompt_tokens: 0,
                completion_tokens: 0,
            },
            used_engine_id: engine.id.into(),
            used_engine_name: engine.name.into(),
            used_model: if model.is_empty() { "default".into() } else { model.into() },
            fallback_reason: None,
        })
    }

    async fn run_acp_agent(
        &self,
        engine: &StaticEngine,
        model: &str,
        req: &EngineTurnRequest,
    ) -> Result<EngineTurnResult, EngineError> {
        let bin = find_program_for_engine(engine.id, engine.program, &self.home_dir).ok_or_else(
            || EngineError::NotInstalled {
                engine_id: engine.id.into(),
                engine_name: engine.name.into(),
                program: engine.program.into(),
                hint: engine.install_hint.into(),
            },
        )?;

        let mut cmd = Command::new(&bin);
        if engine.id == "antigravity" {
            cmd.arg("acp");
            let prof = self.home_dir.join("agents/antigravity/profile");
            let _ = std::fs::create_dir_all(&prof);
            cmd.args([
                "--gemini-dir",
                &prof.display().to_string(),
                "--app-data-dir",
                "antigravity-acp",
                "--process-per-session",
            ]);
        } else if engine.id == "grok-cli" {
            cmd.args(["--permission-mode", &req.approval_mode, "agent"]);
            if !model.is_empty() {
                cmd.args(["-m", model]);
            }
            cmd.arg("stdio");
        } else if engine.id == "copilot" {
            cmd.args(["--acp", "--stdio"]);
        } else {
            cmd.arg("acp");
        }

        if req.workspace_dir.is_dir() {
            cmd.current_dir(&req.workspace_dir);
        }
        cmd.env("PATH", augmented_tool_path())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        let mut child = cmd.spawn()?;
        let mut stdin = child.stdin.take().ok_or_else(|| EngineError::Unavailable {
            engine_id: engine.id.into(),
            detail: "missing ACP stdin".into(),
        })?;
        let stdout = child.stdout.take().ok_or_else(|| EngineError::Unavailable {
            engine_id: engine.id.into(),
            detail: "missing ACP stdout".into(),
        })?;
        let mut reader = BufReader::new(stdout).lines();

        // 1. JSON-RPC initialize
        let init_msg = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": 1,
                "clientCapabilities": {},
                "clientInfo": { "name": "Catbot V2", "version": env!("CARGO_PKG_VERSION") }
            }
        });
        stdin
            .write_all(format!("{init_msg}\n").as_bytes())
            .await?;
        stdin.flush().await?;

        let mut session_id = String::new();
        let mut init_ok = false;
        while let Ok(Ok(Some(line))) =
            tokio::time::timeout(Duration::from_secs(15), reader.next_line()).await
        {
            if let Ok(v) = serde_json::from_str::<Value>(&line)
                && v["id"] == 1
            {
                if v.get("error").is_some() {
                    return Err(EngineError::NotSignedIn {
                        engine_id: engine.id.into(),
                        engine_name: engine.name.into(),
                        hint: engine.sign_in_hint.into(),
                    });
                }
                init_ok = true;
                break;
            }
        }
        if !init_ok {
            return Err(EngineError::Unavailable {
                engine_id: engine.id.into(),
                detail: "ACP initialize timed out".into(),
            });
        }

        // 2. session/new
        let cwd_str = req.workspace_dir.display().to_string();
        let new_sess = json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "session/new",
            "params": { "cwd": cwd_str, "mcpServers": [] }
        });
        stdin
            .write_all(format!("{new_sess}\n").as_bytes())
            .await?;
        stdin.flush().await?;

        while let Ok(Ok(Some(line))) =
            tokio::time::timeout(Duration::from_secs(15), reader.next_line()).await
        {
            if let Ok(v) = serde_json::from_str::<Value>(&line)
                && v["id"] == 2
            {
                if let Some(err) = v.get("error") {
                    let msg = err.to_string().to_ascii_lowercase();
                    if msg.contains("auth") || msg.contains("login") || msg.contains("sign") {
                        return Err(EngineError::NotSignedIn {
                            engine_id: engine.id.into(),
                            engine_name: engine.name.into(),
                            hint: engine.sign_in_hint.into(),
                        });
                    }
                    return Err(EngineError::Unavailable {
                        engine_id: engine.id.into(),
                        detail: err.to_string(),
                    });
                }
                session_id = v["result"]["sessionId"]
                    .as_str()
                    .unwrap_or("")
                    .to_string();
                break;
            }
        }
        if session_id.is_empty() {
            return Err(EngineError::NotSignedIn {
                engine_id: engine.id.into(),
                engine_name: engine.name.into(),
                hint: engine.sign_in_hint.into(),
            });
        }

        // 3. session/prompt
        let prompt = format!(
            "{}\n\n{}",
            req.system_prompt,
            format_conversation_prompt(&req.messages)
        );
        let prompt_msg = json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "session/prompt",
            "params": {
                "sessionId": session_id,
                "prompt": [{ "type": "text", "text": prompt }]
            }
        });
        stdin
            .write_all(format!("{prompt_msg}\n").as_bytes())
            .await?;
        stdin.flush().await?;

        let mut chunks = Vec::new();
        while let Ok(Ok(Some(line))) =
            tokio::time::timeout(Duration::from_secs(180), reader.next_line()).await
        {
            let Ok(v) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            if v["method"] == "session/update" {
                let update = &v["params"]["update"];
                if update["sessionUpdate"] == "agent_message_chunk"
                    && let Some(t) = update["content"]["text"].as_str()
                {
                    chunks.push(t.to_string());
                }
            } else if v["id"] == 3 {
                break;
            }
        }
        let _ = child.kill().await;

        Ok(EngineTurnResult {
            text: chunks.join(""),
            tool_calls: Vec::new(),
            usage: TokenUsage {
                prompt_tokens: 0,
                cached_prompt_tokens: 0,
                completion_tokens: 0,
            },
            used_engine_id: engine.id.into(),
            used_engine_name: engine.name.into(),
            used_model: if model.is_empty() { "default".into() } else { model.into() },
            fallback_reason: None,
        })
    }
}

fn find_static(engine_id: &str) -> Result<&'static StaticEngine, EngineError> {
    let norm = engine_id.trim().to_ascii_lowercase();
    CATALOG
        .iter()
        .find(|e| e.id == norm)
        .ok_or_else(|| EngineError::UnknownEngine(engine_id.to_string()))
}

fn format_conversation_prompt(messages: &[ChatTurnMessage]) -> String {
    if messages.len() == 1 && messages[0].role == "user" {
        return messages[0].content.clone();
    }
    let mut out = String::new();
    for m in messages {
        out.push_str(&format!("[{}]: {}\n\n", m.role, m.content));
    }
    out.trim().to_string()
}

fn sanitize_error(raw: &str, secret: &str) -> String {
    let mut s = raw.to_string();
    if !secret.is_empty() {
        s = s.replace(secret, "[REDACTED]");
    }
    s.chars().take(600).collect()
}

fn user_home_dir() -> PathBuf {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

fn tool_search_dirs() -> Vec<PathBuf> {
    let home = user_home_dir();
    let mut dirs = vec![
        home.join(".local/bin"),
        home.join(".npm-global/bin"),
        home.join("bin"),
        home.join(".bun/bin"),
        home.join(".cargo/bin"),
        PathBuf::from("/usr/local/bin"),
        PathBuf::from("/usr/bin"),
    ];
    if let Ok(versions) = std::fs::read_dir(home.join(".nvm/versions/node")) {
        let mut found: Vec<PathBuf> = versions
            .flatten()
            .map(|e| e.path().join("bin"))
            .filter(|p| p.is_dir())
            .collect();
        found.sort();
        if let Some(newest) = found.pop() {
            dirs.insert(0, newest);
        }
    }
    dirs
}

fn augmented_tool_path() -> OsString {
    let mut dirs: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).collect())
        .unwrap_or_default();
    for d in tool_search_dirs() {
        if !dirs.contains(&d) {
            dirs.push(d);
        }
    }
    std::env::join_paths(dirs).unwrap_or_default()
}

fn find_program_for_engine(engine_id: &str, program: &str, home_dir: &Path) -> Option<PathBuf> {
    let env_key = format!(
        "CATBOT_AGENT_{}",
        engine_id.to_ascii_uppercase().replace('-', "_")
    );
    if let Some(ov) = std::env::var_os(&env_key) {
        let p = PathBuf::from(ov);
        if p.is_file() {
            return Some(p);
        }
    }
    // Check Catbot V2's own agents dir, then V1's read-only downloaded agents dir.
    for root in [
        home_dir.join("agents").join(engine_id),
        user_home_dir()
            .join(".local/share/catbot/agents")
            .join(engine_id),
    ] {
        if let Ok(entries) = std::fs::read_dir(&root) {
            for ent in entries.flatten() {
                let candidate = ent.path().join(program);
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
    }
    for dir in std::env::split_paths(&augmented_tool_path()) {
        let candidate = dir.join(program);
        if candidate.is_file() {
            return Some(candidate);
        }
        #[cfg(windows)]
        {
            for ext in ["exe", "cmd", "bat"] {
                let c = dir.join(format!("{program}.{ext}"));
                if c.is_file() {
                    return Some(c);
                }
            }
        }
    }
    None
}

fn probe_account_signed_in(engine_id: &str, home_dir: &Path) -> bool {
    let home = user_home_dir();
    if home_dir
        .join("agents")
        .join(engine_id)
        .join("signed-in")
        .is_file()
    {
        return true;
    }
    match engine_id {
        "claude" => {
            home.join(".claude/.credentials.json").is_file() || home.join(".claude.json").is_file()
        }
        "codex" | "chatgpt" => home.join(".codex/auth.json").is_file(),
        "antigravity" => {
            home_dir.join("agents/antigravity/profile").is_dir()
                || home
                    .join(".local/share/catbot/agents/antigravity/signed-in-cli")
                    .is_file()
                || home.join(".gemini/antigravity").is_dir()
        }
        "grok-cli" => {
            home.join(".grok").is_dir() || home.join(".config/grok").is_dir()
        }
        _ => home
            .join(".local/share/catbot/agents")
            .join(engine_id)
            .join("signed-in")
            .is_file(),
    }
}

fn extract_https_url(text: &str) -> Option<String> {
    text.split(|c: char| c.is_whitespace() || c.is_control())
        .filter_map(|w| w.find("https://").map(|i| &w[i..]))
        .map(|u| u.trim_end_matches(|c: char| ".,;:)]}>\"'".contains(c)).to_string())
        .find(|u| u.len() > "https://".len())
}

fn extract_device_code(text: &str) -> Option<String> {
    let words: Vec<&str> = text.split_whitespace().collect();
    words.windows(2).find_map(|w| {
        let label = w[0].trim_end_matches(':').to_ascii_lowercase();
        let val = w[1].trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '-');
        let ok = (label == "code" || label == "user_code")
            && (4..=16).contains(&val.len())
            && val.chars().any(|c| c.is_ascii_digit() || c == '-');
        ok.then(|| val.to_string())
    })
}

fn open_https_in_browser(url: &str) {
    if !url.starts_with("https://") {
        return;
    }
    let mut cmd = if let Some(ov) = std::env::var_os("CATBOT_OPEN_WITH").filter(|v| !v.is_empty()) {
        std::process::Command::new(ov)
    } else if cfg!(windows) {
        let mut c = std::process::Command::new("rundll32");
        c.arg("url.dll,FileProtocolHandler");
        c
    } else if cfg!(target_os = "macos") {
        std::process::Command::new("open")
    } else {
        std::process::Command::new("xdg-open")
    };
    let _ = cmd
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{Json, Router, http::StatusCode, routing::post};
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn catalogs_all_31_v1_engines_in_three_groups_and_protects_keys() {
        let tmp = tempfile::tempdir().unwrap();
        let hub = EngineHub::new(tmp.path().to_path_buf());
        let engines = hub.list_engines(&["llama3.1:8b".into()]);
        assert_eq!(engines.len(), 31);
        assert!(engines.iter().any(|e| e.id == "claude" && e.group == EngineGroup::Account));
        assert!(engines.iter().any(|e| e.id == "antigravity" && e.group == EngineGroup::Account));
        assert!(engines.iter().any(|e| e.id == "openrouter" && e.group == EngineGroup::Api));
        assert!(engines.iter().any(|e| e.id == "ollama" && e.group == EngineGroup::Local && e.ready));

        // Key store masks last 4 chars and never leaks raw key in descriptors or debug output.
        let masked = hub.set_api_key("openai", "sk-super-secret-9876").unwrap();
        assert_eq!(masked, "••••9876");
        let desc = hub.describe_engine("openai", &[]).unwrap();
        assert!(desc.ready);
        assert_eq!(desc.key_last4.as_deref(), Some("••••9876"));
        let serialized = serde_json::to_string(&desc).unwrap();
        assert!(!serialized.contains("sk-super-secret"));
    }

    #[tokio::test]
    async fn cloud_fallback_advances_on_429_and_returns_to_primary_while_local_never_leaks() {
        let tmp = tempfile::tempdir().unwrap();
        let hub = EngineHub::new(tmp.path().to_path_buf());
        hub.set_api_key("openai", "sk-test-openai-1111").unwrap();
        hub.set_api_key("xai", "xai-test-key-2222").unwrap();

        let primary_hits = Arc::new(AtomicUsize::new(0));
        let p_hits = Arc::clone(&primary_hits);
        let primary_app = Router::new().route(
            "/chat/completions",
            post(move || {
                let hits = Arc::clone(&p_hits);
                async move {
                    let n = hits.fetch_add(1, Ordering::SeqCst);
                    if n == 0 {
                        (StatusCode::TOO_MANY_REQUESTS, Json(json!({ "error": "rate limit" })))
                    } else {
                        (
                            StatusCode::OK,
                            Json(json!({
                                "choices": [{ "message": { "content": "primary openai reply" } }],
                                "usage": { "prompt_tokens": 10, "completion_tokens": 5 }
                            })),
                        )
                    }
                }
            }),
        );
        let fb_app = Router::new().route(
            "/chat/completions",
            post(|| async {
                (
                    StatusCode::OK,
                    Json(json!({
                        "choices": [{ "message": { "content": "fallback grok reply" } }],
                        "usage": { "prompt_tokens": 9, "completion_tokens": 4 }
                    })),
                )
            }),
        );

        let l1 = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let a1 = l1.local_addr().unwrap();
        tokio::spawn(async move { let _ = axum::serve(l1, primary_app).await; });

        let l2 = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let a2 = l2.local_addr().unwrap();
        tokio::spawn(async move { let _ = axum::serve(l2, fb_app).await; });

        hub.set_url_override("openai", format!("http://{a1}"));
        hub.set_url_override("xai", format!("http://{a2}"));
        // Point local ollama at a closed port to verify local-only bot never calls cloud.
        hub.set_url_override("ollama", "http://127.0.0.1:1".into());

        let (_tx, rx) = watch::channel(false);
        let base_req = EngineTurnRequest {
            engine_id: "openai".into(),
            model: Some("gpt-5".into()),
            effort: None,
            approval_mode: "default".into(),
            system_prompt: "Be helpful.".into(),
            messages: vec![ChatTurnMessage { role: "user".into(), content: "hi".into() }],
            tools: Vec::new(),
            workspace_dir: tmp.path().to_path_buf(),
            max_tokens: 512,
            ollama_num_ctx: 8192,
        };
        let fallbacks = vec![FallbackEntry {
            engine: "xai".into(),
            model: Some("grok-4.7".into()),
        }];

        // Turn 1: primary 429 -> falls back to xai and explains why!
        let r1 = hub
            .run_turn_with_fallbacks(base_req.clone(), &fallbacks, rx.clone())
            .await
            .unwrap();
        assert_eq!(r1.used_engine_id, "xai");
        assert_eq!(r1.text, "fallback grok reply");
        assert!(r1.fallback_reason.is_some());

        // Turn 2: automatically returns to primary AI!
        let r2 = hub
            .run_turn_with_fallbacks(base_req, &fallbacks, rx.clone())
            .await
            .unwrap();
        assert_eq!(r2.used_engine_id, "openai");
        assert_eq!(r2.text, "primary openai reply");
        assert!(r2.fallback_reason.is_none());

        // Local bot with NO fallbacks NEVER leaks to any cloud engine!
        let local_req = EngineTurnRequest {
            engine_id: "ollama".into(),
            model: Some("llama3.1:8b".into()),
            effort: None,
            approval_mode: "default".into(),
            system_prompt: "Local only.".into(),
            messages: vec![ChatTurnMessage { role: "user".into(), content: "hi".into() }],
            tools: Vec::new(),
            workspace_dir: tmp.path().to_path_buf(),
            max_tokens: 512,
            ollama_num_ctx: 8192,
        };
        let local_err = hub
            .run_turn_with_fallbacks(local_req, &[], rx)
            .await
            .unwrap_err();
        assert!(matches!(local_err, EngineError::Unavailable { ref engine_id, .. } if engine_id == "ollama"));
    }
}
