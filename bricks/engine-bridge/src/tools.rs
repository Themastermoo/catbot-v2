//! Catbot's own tools, on the way to a program.

use std::time::Duration;

use engine_port::ToolsDoor;
use serde_json::{Value, json};

use crate::{Helper, NO_SOCKET, SERVER_NAME};

/// The longest a tool call may take, waiting for the person included.
pub const TOOL_WAIT: Duration = Duration::from_secs(2 * 60 * 60 + 10 * 60);
const URL: &str = "CATBOT_TOOLS_URL";
const KEY: &str = "CATBOT_TOOLS_KEY";

/// How a program reaches Catbot's tools.
#[derive(Clone, PartialEq, Eq)]
pub enum ToolsServer {
    /// Through the helper, on its input and output: every program can.
    Stdio { command: String, args: Vec<String>, env: Vec<(String, String)> },
    /// Straight to the door.
    Http { url: String, key: String },
}

/// The way for this turn: the helper when there is one, else HTTP when the program speaks it.
pub fn tools_server(helper: Option<&Helper>, door: Option<&ToolsDoor>, speaks_http: bool) -> Option<ToolsServer> {
    let door = door?;
    match helper {
        Some(helper) => {
            let (command, args) = helper.command(NO_SOCKET);
            Some(ToolsServer::Stdio { command, args, env: env_of(door) })
        }
        None if speaks_http => Some(ToolsServer::Http { url: door.url.clone(), key: door.key.clone() }),
        None => None,
    }
}

pub(crate) fn env_of(door: &ToolsDoor) -> Vec<(String, String)> {
    vec![(URL.into(), door.url.clone()), (KEY.into(), door.key.clone())]
}

impl ToolsServer {
    pub fn name(&self) -> &'static str {
        SERVER_NAME
    }

    /// As ACP lists a session's servers.
    pub fn for_acp(&self) -> Value {
        let pairs = |list: &[(String, String)]| list.iter().map(|(name, value)| json!({ "name": name, "value": value })).collect::<Vec<_>>();
        match self {
            Self::Stdio { command, args, env } => json!({ "name": SERVER_NAME, "command": command, "args": args, "env": pairs(env) }),
            Self::Http { url, key } => json!({ "type": "http", "name": SERVER_NAME, "url": url, "headers": [{ "name": "Authorization", "value": format!("Bearer {key}") }] }),
        }
    }

    /// As Claude Code's config, Codex's settings and Pi take a server.
    pub fn for_config(&self) -> Value {
        match self {
            Self::Stdio { command, args, env } => json!({ "command": command, "args": args, "env": env.iter().map(|(k, v)| (k.clone(), json!(v))).collect::<serde_json::Map<_, _>>() }),
            Self::Http { url, key } => json!({ "type": "http", "url": url, "headers": { "Authorization": format!("Bearer {key}") } }),
        }
    }
}

/// The helper's own line to the door.
pub struct DoorClient {
    door: ToolsDoor,
    http: reqwest::Client,
}

impl DoorClient {
    pub fn from_env() -> Option<Self> {
        let var = |name| std::env::var(name).ok().filter(|v: &String| !v.is_empty());
        Some(Self::new(ToolsDoor { url: var(URL)?, key: var(KEY)? }))
    }

    pub fn new(door: ToolsDoor) -> Self {
        // The door is on this computer: no proxy between, and no page to be sent on to.
        let http = reqwest::Client::builder().no_proxy().redirect(reqwest::redirect::Policy::none()).build().unwrap_or_default();
        Self { door, http }
    }

    /// One MCP request to the door: its result, or why there is none.
    pub async fn call(&self, method: &str, params: Value) -> Result<Value, String> {
        let id = uuid::Uuid::new_v4().to_string();
        let answer = self
            .http
            .post(&self.door.url)
            .timeout(if method == "tools/call" { TOOL_WAIT } else { Duration::from_secs(30) })
            .bearer_auth(&self.door.key)
            .header("accept", "application/json, text/event-stream")
            .json(&json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }))
            .send()
            .await
            .map_err(|_| "Catbot didn't answer.".to_string())?;
        let status = answer.status();
        let text = answer.text().await.map_err(|_| "Catbot's answer broke off.".to_string())?;
        // A door may answer as JSON or as an event stream.
        let message = std::iter::once(text.as_str()).chain(text.lines().filter_map(|l| l.strip_prefix("data:"))).filter_map(|t| serde_json::from_str::<Value>(t.trim()).ok()).find(|m| m["id"] == id.as_str());
        match message {
            Some(message) if message["error"].is_object() => Err(message["error"]["message"].as_str().unwrap_or("Catbot refused.").to_string()),
            Some(message) => Ok(message["result"].clone()),
            None => Err(format!("Catbot answered {status}.")),
        }
    }
}
