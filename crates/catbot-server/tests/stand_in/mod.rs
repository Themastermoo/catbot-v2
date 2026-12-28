//! Catbot at a real door, with a stand-in for Ollama on 127.0.0.1.
#![allow(dead_code)]

use std::collections::{HashMap, VecDeque};
use std::net::SocketAddr;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::{Json, Router, body::Body, extract::State, response::Response, routing::post};
use catbot_foundation::HostConfig;
use catbot_server::{AssembledHost, build_router};
use serde_json::{Value, json};

/// Says what it was told to, bot by bot, in the way Ollama streams it.
#[derive(Clone, Default)]
pub struct Ollama {
    says: Arc<Mutex<HashMap<String, VecDeque<Value>>>>,
    pub asked: Arc<Mutex<Vec<Value>>>,
}

impl Ollama {
    /// What this bot's AI says next, in order.
    pub fn will(&self, bot: &str, says: Vec<Value>) {
        self.says.lock().unwrap().entry(bot.into()).or_default().extend(says);
    }

    fn next(&self, body: &Value) -> Value {
        // A one-off question, such as for a chat's name, has no tools.
        if body["tools"].is_null() {
            return json!({ "content": "A fine name" });
        }
        let told = body["messages"][0]["content"].as_str().unwrap_or_default().to_string();
        let mut says = self.says.lock().unwrap();
        let bot = says.iter_mut().find(|(bot, _)| told.contains(&format!("Bots/{bot}.md")));
        bot.and_then(|(_, next)| next.pop_front()).unwrap_or_else(|| json!({ "content": "Nothing more." }))
    }

    /// Everything that went to this bot's AI, one entry for each request.
    pub fn read_by(&self, bot: &str) -> Vec<Value> {
        let note = format!("Bots/{bot}.md");
        let asked = self.asked.lock().unwrap();
        asked.iter().filter(|b| !b["tools"].is_null() && b["messages"][0]["content"].as_str().is_some_and(|t| t.contains(&note))).cloned().collect()
    }
}

async fn chat(State(ollama): State<Ollama>, Json(body): Json<Value>) -> Response {
    ollama.asked.lock().unwrap().push(body.clone());
    let next = ollama.next(&body);
    if next["hang"] == true {
        std::future::pending::<()>().await;
    }
    let mut parts: Vec<Value> = next["parts"].as_array().into_iter().flatten().map(|p| json!({ "message": { "content": p }, "done": false })).collect();
    if parts.is_empty() {
        parts.push(json!({ "message": next, "done": false }));
    }
    parts.push(json!({ "message": { "content": "" }, "done": true, "done_reason": "stop", "prompt_eval_count": 50, "eval_count": 5 }));
    let lines = futures_util::stream::unfold(parts.into_iter(), |mut parts| async {
        let line = parts.next()?;
        tokio::time::sleep(Duration::from_millis(5)).await;
        Some((Ok::<_, std::io::Error>(format!("{line}\n")), parts))
    });
    Response::new(Body::from_stream(lines))
}

pub async fn listen(app: Router) -> SocketAddr {
    listen_task(app).await.0
}

pub async fn listen_task(app: Router) -> (SocketAddr, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (addr, task)
}

pub struct Home {
    pub host: Arc<AssembledHost>,
    pub ollama: Ollama,
    pub base: String,
    pub http: reqwest::Client,
    servers: Vec<tokio::task::JoinHandle<()>>,
    // Declared last so background server tasks and `host` drop before the temp dir is removed.
    pub tmp: Arc<tempfile::TempDir>,
}

impl Drop for Home {
    fn drop(&mut self) {
        for task in self.servers.drain(..) {
            task.abort();
        }
    }
}

pub fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

pub fn call(tool: &str, arguments: Value) -> Value {
    json!({ "content": "", "tool_calls": [{ "function": { "name": tool, "arguments": arguments } }] })
}

pub fn say(text: &str) -> Value {
    json!({ "content": text })
}

impl Home {
    pub async fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        write(&tmp.path().join("codex/Plan.md"), "# Plan\nbeans in the codex");
        write(&tmp.path().join("vault/Bots/Palette.md"), "beans, privately");
        Self::at(Arc::new(tmp), true).await
    }

    /// Twice at the same place is a restart, when it isn't in memory.
    pub async fn at(tmp: Arc<tempfile::TempDir>, in_memory: bool) -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let config = HostConfig {
            home_dir: tmp.path().join("home"),
            listen_addr: addr,
            codex_vault: Some(tmp.path().join("codex")),
            memory_vault: Some(tmp.path().join("vault")),
            codex_env: None,
        };
        let host = AssembledHost::boot(config, in_memory, Some(vec![])).unwrap();
        let ollama = Ollama::default();
        let (ai, ai_task) = listen_task(Router::new().route("/api/chat", post(chat)).with_state(ollama.clone())).await;
        host.engine_hub.set_url_override("ollama", format!("http://{ai}"));
        host.start();
        let app = build_router(host.clone());
        let app_task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Self {
            host,
            ollama,
            base: format!("http://{addr}"),
            http: reqwest::Client::builder().no_proxy().build().unwrap(),
            servers: vec![ai_task, app_task],
            tmp,
        }
    }

    pub async fn send(&self, method: &str, path: &str, body: Value) -> (u16, Value) {
        let answer = self.http.request(method.parse().unwrap(), format!("{}{path}", self.base)).json(&body).send().await.unwrap();
        (answer.status().as_u16(), answer.json().await.unwrap_or(Value::Null))
    }

    pub async fn get(&self, path: &str) -> Value {
        self.http.get(format!("{}{path}", self.base)).send().await.unwrap().json().await.unwrap()
    }

    pub async fn until(&self, path: &str, done: impl Fn(&Value) -> bool) -> Value {
        for _ in 0..1000 {
            let answer = self.get(path).await;
            if done(&answer) {
                return answer;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("{path} never got there: {}", self.get(path).await);
    }

    /// Sends words to a bot; the chat they went to.
    pub async fn tell(&self, bot: &str, text: &str) -> String {
        let (status, sent) = self.send("POST", "/rpc/v1/turns", json!({ "bot_id": bot, "text": text })).await;
        assert_eq!(status, 200, "{sent}");
        sent["thread_id"].as_str().unwrap().into()
    }

    /// The chat's messages, once one says this.
    pub async fn says(&self, chat: &str, words: &str) -> Vec<Value> {
        let has = |m: &Value| m["content"].as_str().is_some_and(|c| c.contains(words));
        let got = self.until(&format!("/rpc/v1/threads/{chat}/messages"), |v| v["messages"].as_array().unwrap().iter().any(has)).await;
        got["messages"].as_array().unwrap().clone()
    }

    /// The question that waits now.
    pub async fn question(&self) -> Value {
        self.until("/rpc/v1/asks", |a| !a["asks"].as_array().unwrap().is_empty()).await["asks"][0].clone()
    }

    pub async fn answer(&self, ask: &Value, answer: &str) {
        let path = format!("/rpc/v1/asks/{}/answer", ask["ask_id"].as_str().unwrap());
        assert_eq!(self.send("POST", &path, json!({ "answer": answer })).await.0, 200);
    }

    pub fn change_bot(&self, bot: &str, change: impl FnOnce(&mut chat_hub::BotProfile)) {
        let mut profile = self.host.chat_hub.get_bot(bot).unwrap();
        change(&mut profile);
        self.host.chat_hub.upsert_bot(profile).unwrap();
    }
}
