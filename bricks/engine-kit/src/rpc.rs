//! JSON-RPC with a program over its input and output, one message a line.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::AsyncWriteExt;
use tokio::process::ChildStdin;
use tokio::sync::oneshot;

type Waiting = Arc<Mutex<HashMap<u64, oneshot::Sender<Result<Value, String>>>>>;

#[derive(Clone)]
pub struct RpcLink {
    stdin: Arc<tokio::sync::Mutex<ChildStdin>>,
    waiting: Waiting,
    next: Arc<AtomicU64>,
    /// Who is at the other end, for the words of an error.
    who: Arc<str>,
    /// Codex leaves `"jsonrpc": "2.0"` out.
    versioned: bool,
}

struct WaitGuard(Waiting, u64);
impl Drop for WaitGuard {
    fn drop(&mut self) {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).remove(&self.1);
    }
}

impl RpcLink {
    pub fn new(stdin: ChildStdin, who: &str, versioned: bool) -> Self {
        Self { stdin: Arc::new(tokio::sync::Mutex::new(stdin)), waiting: Arc::default(), next: Arc::default(), who: who.into(), versioned }
    }

    async fn send(&self, mut message: Value) -> Result<(), String> {
        if self.versioned {
            message["jsonrpc"] = json!("2.0");
        }
        let line = format!("{message}\n");
        let mut stdin = self.stdin.lock().await;
        stdin.write_all(line.as_bytes()).await.map_err(|e| format!("{} stopped listening ({e})", self.who))
    }

    /// A request, and its answer or the other end's error.
    pub async fn call(&self, method: &str, params: Value, within: Option<Duration>) -> Result<Value, String> {
        let id = self.next.fetch_add(1, Ordering::Relaxed) + 1;
        let (tx, rx) = oneshot::channel();
        self.waiting.lock().unwrap_or_else(|e| e.into_inner()).insert(id, tx);
        let _guard = WaitGuard(self.waiting.clone(), id);
        self.send(json!({ "id": id, "method": method, "params": params })).await?;
        let answer = match within {
            Some(limit) => tokio::time::timeout(limit, rx).await.map_err(|_| format!("{method} got no answer in {} seconds", limit.as_secs()))?,
            None => rx.await,
        };
        answer.map_err(|_| format!("{} stopped", self.who))?
    }

    pub async fn notify(&self, method: &str) -> Result<(), String> {
        self.send(json!({ "method": method })).await
    }

    pub async fn reply(&self, id: &Value, result: Value) {
        let _ = self.send(json!({ "id": id, "result": result })).await;
    }

    pub async fn refuse(&self, id: &Value, code: i64, message: &str) {
        let _ = self.send(json!({ "id": id, "error": { "code": code, "message": message } })).await;
    }

    /// Hands an answer to whoever asked. False when the message isn't an answer.
    pub fn answered(&self, message: &Value) -> bool {
        if message.get("method").is_some() {
            return false;
        }
        let Some(id) = message.get("id").and_then(Value::as_u64) else { return false };
        if let Some(waiter) = self.waiting.lock().unwrap_or_else(|e| e.into_inner()).remove(&id) {
            let _ = waiter.send(match message.get("error") {
                Some(error) => Err(error["message"].as_str().unwrap_or("it refused").to_string()),
                None => Ok(message["result"].clone()),
            });
        }
        true
    }

    /// The other end closed: nothing still waiting will be answered.
    pub fn closed(&self) {
        self.waiting.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }
}
