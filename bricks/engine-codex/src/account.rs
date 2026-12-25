//! Codex outside a turn: who is signed in, signing in, its models, and shortening a thread.

use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use engine_kit::{AbortOnDrop, Homes, RpcLink};
use serde::Serialize;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Child;
use tokio::sync::mpsc;

use crate::turn::{START_TIME, initialize, spawn};
use crate::{CodexModel, home};

/// How long a sign-in waits for the person.
const SIGN_IN_TIME: Duration = Duration::from_secs(15 * 60);

/// A short talk with `codex app-server`.
struct Talk {
    link: RpcLink,
    notes: mpsc::Receiver<Value>,
    _reader: AbortOnDrop<()>,
    _child: Child,
}

impl Talk {
    async fn open(program: &Path, homes: &Homes, codex_home: &Path) -> Result<Talk, String> {
        std::fs::create_dir_all(codex_home).map_err(|e| format!("couldn't make {}: {e}", codex_home.display()))?;
        // Nobody reads its error output here, and a full pipe would stop it.
        let mut child = spawn(program, homes, codex_home, codex_home, &[], None, Stdio::null()).map_err(|e| e.message)?;
        let link = RpcLink::new(child.stdin.take().expect("stdin is piped"), "Codex", false);
        let stdout = child.stdout.take().expect("stdout is piped");
        let (tx, notes) = mpsc::channel(64);
        let reading = link.clone();
        let reader = AbortOnDrop(tokio::spawn(async move {
            let mut lines = BufReader::new(stdout).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let Ok(message) = serde_json::from_str::<Value>(line.trim()) else { continue };
                if reading.answered(&message) {
                    continue;
                }
                match message.get("id") {
                    Some(id) => reading.refuse(id, -32601, "Catbot doesn't answer that here").await,
                    // Only the end of a sign-in or a turn is waited for; the rest may be lost.
                    None if message["method"].as_str().is_some_and(|m| m.ends_with("/completed")) => {
                        let _ = tx.send(message).await;
                    }
                    None => {}
                }
            }
            reading.closed();
        }));
        let talk = Talk { link, notes, _reader: reader, _child: child };
        initialize(&talk.link).await?;
        Ok(talk)
    }

    async fn call(&self, method: &str, params: Value) -> Result<Value, String> {
        self.link.call(method, params, Some(START_TIME)).await
    }

    async fn note(&mut self, method: &str) -> Option<Value> {
        while let Some(note) = self.notes.recv().await {
            if note["method"] == method {
                return Some(note["params"].clone());
            }
        }
        None
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Account {
    pub signed_in: bool,
    pub email: Option<String>,
    pub plan: Option<String>,
}

/// Who the person's Codex is signed in as.
pub async fn account(program: &Path, homes: &Homes) -> Result<Account, String> {
    let read = Talk::open(program, homes, &homes.codex()).await?.call("account/read", json!({})).await?;
    let account = &read["account"];
    let word = |key: &str| account[key].as_str().map(str::to_string);
    Ok(Account { signed_in: account["type"].is_string(), email: word("email"), plan: word("planType") })
}

/// The models Codex offers this account.
pub async fn models(program: &Path, homes: &Homes) -> Result<Vec<CodexModel>, String> {
    home::link_sign_in(homes).map_err(|e| e.to_string())?;
    let listed = Talk::open(program, homes, &home::bots(homes)).await?.call("model/list", json!({})).await?;
    let models = listed["data"].as_array().into_iter().flatten().filter(|m| m["hidden"] != true);
    Ok(models
        .filter_map(|m| {
            let id = m["id"].as_str()?;
            // The levels come as words or as `{ reasoningEffort, description }`.
            let efforts = m["supportedReasoningEfforts"].as_array().into_iter().flatten().filter_map(|e| e.as_str().or(e["reasoningEffort"].as_str()).or(e["effort"].as_str()));
            Some(CodexModel { id: id.into(), label: m["displayName"].as_str().unwrap_or(id).into(), efforts: efforts.map(str::to_string).collect(), default: m["isDefault"] == true })
        })
        .collect())
}

/// Codex's own way to shorten a thread: it carries on from its summary.
pub async fn compact(program: &Path, homes: &Homes, folder: &Path, thread: &str) -> Result<(), String> {
    home::link_sign_in(homes).map_err(|e| e.to_string())?;
    let mut talk = Talk::open(program, homes, &home::bots(homes)).await?;
    talk.call("thread/resume", json!({ "threadId": thread, "cwd": folder })).await?;
    talk.call("thread/compact/start", json!({ "threadId": thread })).await?;
    let ended = tokio::time::timeout(Duration::from_secs(300), talk.note("turn/completed")).await.map_err(|_| "Codex took more than five minutes to shorten the chat")?;
    let turn = &ended.ok_or("Codex stopped before it finished")?["turn"];
    match turn["status"].as_str() {
        Some("completed") | None => Ok(()),
        Some(other) => Err(turn["error"]["message"].as_str().map(str::to_string).unwrap_or_else(|| format!("it ended {other}"))),
    }
}

/// What a sign-in shows: the page, and the code to type there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignInPage {
    pub url: Option<String>,
    pub code: Option<String>,
}

/// Signs the person's Codex in with a code typed on OpenAI's page, on any device. `finished` hears
/// how it ended. Dropping the task gives up.
pub async fn sign_in(program: &Path, homes: &Homes, finished: impl FnOnce(Result<(), String>) + Send + 'static) -> Result<(SignInPage, tokio::task::JoinHandle<()>), String> {
    let mut talk = Talk::open(program, homes, &homes.codex()).await?;
    let started = talk.call("account/login/start", json!({ "type": "chatgptDeviceCode" })).await?;
    let page = SignInPage {
        url: started["verificationUrl"].as_str().or(started["authUrl"].as_str()).filter(|u| u.starts_with("https://")).map(str::to_string),
        code: started["userCode"].as_str().map(str::to_string),
    };
    let task = tokio::spawn(async move {
        let ended = tokio::time::timeout(SIGN_IN_TIME, talk.note("account/login/completed")).await;
        drop(talk);
        finished(match ended {
            Err(_) => Err("it waited fifteen minutes without a sign-in".into()),
            Ok(None) => Err("Codex stopped".into()),
            Ok(Some(end)) if end["success"] == true => Ok(()),
            Ok(Some(end)) => Err(end["error"].as_str().unwrap_or("OpenAI didn't confirm it").to_string()),
        });
    });
    Ok((page, task))
}

/// One of the plan's windows: how much of it is used, and when it starts again.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PlanWindow {
    pub label: String,
    pub used_percent: f64,
    pub resets_at: Option<chrono::DateTime<chrono::Utc>>,
}

/// How much of the ChatGPT plan is used, as the person's Codex says it.
pub async fn plan_windows(program: &Path, homes: &Homes) -> Result<Vec<PlanWindow>, String> {
    let read = async { Talk::open(program, homes, &homes.codex()).await?.call("account/rateLimits/read", json!({})).await };
    let body = tokio::time::timeout(Duration::from_secs(30), read).await.map_err(|_| "Codex took too long to say its usage.")??;
    let windows = ["primary", "secondary"].iter().filter_map(|key| {
        let window = &body["rateLimits"][*key];
        let used_percent = window["usedPercent"].as_f64()?.clamp(0.0, 100.0);
        let label = match window["windowDurationMins"].as_i64().unwrap_or(0) {
            1..=480 => "This session".to_string(),
            m if m >= 6 * 24 * 60 => "This week".to_string(),
            0 => "Usage".to_string(),
            m => format!("Every {} hours", m / 60),
        };
        // Seconds, though milliseconds have been seen too.
        let resets_at = window["resetsAt"].as_i64().map(|t| if t > 100_000_000_000 { t / 1000 } else { t }).and_then(|t| chrono::DateTime::from_timestamp(t, 0));
        Some(PlanWindow { label, used_percent, resets_at })
    });
    Ok(windows.collect())
}
