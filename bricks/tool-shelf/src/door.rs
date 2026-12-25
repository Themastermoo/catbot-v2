//! The door for account programs: MCP over HTTP, with a key for each turn.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};

use base64::Engine as _;
use serde_json::{Value, json};
use tokio::sync::watch;
use turn_port::{ToolContext, ToolProviderPort};
use uuid::Uuid;

const PROTOCOL: &str = "2025-06-18";
const KNOWN_PROTOCOLS: &[&str] = &["2024-11-05", "2025-03-26", PROTOCOL];

struct Grant {
    ctx: ToolContext,
    ended: watch::Receiver<bool>,
    assets: Arc<Mutex<Vec<Uuid>>>,
}

type Grants = Arc<Mutex<HashMap<String, Arc<Grant>>>>;

/// A picture on the Asset Bus: its kind (`image/png`) and its bytes. None: not a picture, or too big.
pub type ReadPicture = Arc<dyn Fn(Uuid) -> Option<(String, Vec<u8>)> + Send + Sync>;

/// The most pictures one answer carries.
const MOST_PICTURES: usize = 4;

pub struct ToolDoor {
    tools: Arc<dyn ToolProviderPort>,
    pictures: Option<ReadPicture>,
    grants: Grants,
}

/// One turn's key. Dropping it ends the key, and any call still running with it.
pub struct DoorPass {
    key: String,
    grants: Grants,
    assets: Arc<Mutex<Vec<Uuid>>>,
    end: watch::Sender<bool>,
}

impl DoorPass {
    pub fn key(&self) -> &str {
        &self.key
    }

    /// The files that tools made through this door since the last time this was asked.
    pub fn take_assets(&self) -> Vec<Uuid> {
        std::mem::take(&mut *self.assets.lock().unwrap_or_else(|e| e.into_inner()))
    }
}

impl std::fmt::Debug for DoorPass {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("DoorPass")
    }
}

impl Drop for DoorPass {
    fn drop(&mut self) {
        locked(&self.grants).remove(&self.key);
        let _ = self.end.send(true);
    }
}

/// What the host sends back.
#[derive(Debug, Clone, PartialEq)]
pub enum DoorAnswer {
    /// 200 with this JSON.
    Json(Value),
    /// 202 with nothing: a notification needs no answer.
    Accepted,
    /// 401: no such key, or its turn is over.
    NoKey,
}

fn locked(grants: &Grants) -> MutexGuard<'_, HashMap<String, Arc<Grant>>> {
    grants.lock().unwrap_or_else(|e| e.into_inner())
}

impl ToolDoor {
    pub fn new(tools: Arc<dyn ToolProviderPort>) -> Self {
        Self { tools, pictures: None, grants: Grants::default() }
    }

    /// Lets the program's AI see the pictures that a tool made, not only read about them.
    pub fn with_pictures(mut self, read: ReadPicture) -> Self {
        self.pictures = Some(read);
        self
    }

    async fn content(&self, text: String, assets: &[Uuid]) -> Value {
        let mut content = vec![json!({ "type": "text", "text": text })];
        if let Some(read) = self.pictures.clone().filter(|_| !assets.is_empty()) {
            let ids = assets.to_vec();
            let seen = tokio::task::spawn_blocking(move || ids.into_iter().filter_map(|id| read(id)).take(MOST_PICTURES).collect::<Vec<_>>());
            for (mime, bytes) in seen.await.unwrap_or_default() {
                content.push(json!({ "type": "image", "data": base64::engine::general_purpose::STANDARD.encode(bytes), "mimeType": mime }));
            }
        }
        Value::Array(content)
    }

    pub fn open(&self, ctx: ToolContext) -> DoorPass {
        let key = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
        let (end, ended) = watch::channel(false);
        let assets = Arc::new(Mutex::new(Vec::new()));
        locked(&self.grants).insert(key.clone(), Arc::new(Grant { ctx, ended, assets: assets.clone() }));
        DoorPass { key, grants: self.grants.clone(), assets, end }
    }

    /// Answers one JSON-RPC message sent with `key`.
    pub async fn answer(&self, key: &str, message: &Value) -> DoorAnswer {
        let Some(grant) = locked(&self.grants).get(key).cloned() else { return DoorAnswer::NoKey };
        let id = message["id"].clone();
        if id.is_null() {
            return DoorAnswer::Accepted;
        }
        let result = match message["method"].as_str().unwrap_or_default() {
            "initialize" => {
                let asked = message["params"]["protocolVersion"].as_str().unwrap_or(PROTOCOL);
                let version = if KNOWN_PROTOCOLS.contains(&asked) { asked } else { PROTOCOL };
                json!({ "protocolVersion": version, "capabilities": { "tools": {} }, "serverInfo": { "name": "catbot", "version": env!("CARGO_PKG_VERSION") } })
            }
            "ping" => json!({}),
            "tools/list" => {
                let tools: Vec<Value> = self
                    .tools
                    .tools(&grant.ctx)
                    .await
                    .into_iter()
                    .map(|t| json!({ "name": t.name, "description": t.description, "inputSchema": t.parameters }))
                    .collect();
                json!({ "tools": tools })
            }
            "tools/call" => {
                let name = message["params"]["name"].as_str().unwrap_or_default();
                let args = match &message["params"]["arguments"] {
                    Value::Null => json!({}),
                    given => given.clone(),
                };
                let mut ended = grant.ended.clone();
                let output = tokio::select! {
                    output = self.tools.call(&grant.ctx, name, &args) => output,
                    _ = ended.wait_for(|over| *over) => return DoorAnswer::NoKey,
                };
                grant.assets.lock().unwrap_or_else(|e| e.into_inner()).extend(&output.assets);
                json!({ "content": self.content(output.text, &output.assets).await, "isError": !output.ok })
            }
            other => {
                return DoorAnswer::Json(json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32601, "message": format!("no method {other}") } }));
            }
        };
        DoorAnswer::Json(json!({ "jsonrpc": "2.0", "id": id, "result": result }))
    }
}
