//! One turn: the handshake, the thread, the message, and waiting for its end.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use engine_bridge::{ToolsServer, tools_server};
use engine_kit::{AbortOnDrop, Asker, Homes, PrivateDir, RpcLink, Speaker, command, first_prompt, kind_of, read_stderr_tail, resumed_prompt, says_sign_in};
use engine_port::{ApprovalMode, EngineFailure, EngineOutcome, EngineSession, EngineTurn, EngineUsage, FailureKind, TurnLinks};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, ChildStdout};
use tokio::sync::mpsc;

use crate::hear::{Heard, notice};
use crate::{CodexDriver, SIGN_IN, home, plan, serve};

pub const START_TIME: Duration = Duration::from_secs(90);
/// How long Codex has to take words put into its turn.
const STEER_TIME: Duration = Duration::from_secs(10);

/// Codex's sandbox and approval policy for a bot's approval level. "Ask" runs it read-only, so
/// every change asks.
pub fn policy(mode: ApprovalMode) -> (&'static str, &'static str) {
    match mode {
        ApprovalMode::BypassPermissions => ("danger-full-access", "never"),
        ApprovalMode::AcceptEdits | ApprovalMode::Auto => ("workspace-write", "untrusted"),
        ApprovalMode::Default | ApprovalMode::Plan => ("read-only", "untrusted"),
    }
}

/// Starts `codex app-server` in a Codex home.
pub fn spawn(program: &Path, homes: &Homes, codex_home: &Path, cwd: &Path, settings: &[String], token: Option<&str>, stderr: Stdio) -> Result<Child, EngineFailure> {
    let mut start = command(program, homes);
    // The sign-in is the only way in: a stray key would bill what the plan covers.
    start.args(settings).arg("app-server").env("CODEX_HOME", codex_home).env_remove("OPENAI_API_KEY").current_dir(cwd).stderr(stderr);
    if let Some(token) = token {
        start.env("CATBOT_CHATGPT_TOKEN", token);
    }
    start.spawn().map_err(|e| {
        let kind = if program.is_file() { FailureKind::Failed } else { FailureKind::NotInstalled };
        EngineFailure::new(kind, format!("Couldn't start Codex: {e}"))
    })
}

pub async fn initialize(link: &RpcLink) -> Result<(), String> {
    link.call("initialize", json!({ "clientInfo": { "name": "catbot", "title": "Catbot", "version": env!("CARGO_PKG_VERSION") } }), Some(START_TIME)).await?;
    link.notify("initialized").await
}

impl CodexDriver {
    pub(crate) async fn run(&self, turn: &EngineTurn, links: &TurnLinks, session: &Mutex<Option<EngineSession>>) -> Result<EngineOutcome, EngineFailure> {
        let failed = |why: String| EngineFailure::new(FailureKind::Failed, why);
        let mut child = match &self.plan {
            Some(plan) => {
                let token = plan.access_token().await.map_err(|why| EngineFailure::new(FailureKind::NotSignedIn, why))?;
                let codex_home = home::plan(&self.homes);
                std::fs::create_dir_all(&codex_home).map_err(|e| failed(format!("Catbot couldn't make Codex's folder: {e}")))?;
                spawn(&self.program, &self.homes, &codex_home, &turn.folders.workspace, &plan::codex_args(plan.resource()), Some(&token), Stdio::piped())?
            }
            None => {
                if !home::link_sign_in(&self.homes).map_err(|e| failed(format!("Catbot couldn't link Codex's sign-in: {e}")))? {
                    return Err(EngineFailure::new(FailureKind::NotSignedIn, format!("Codex isn't signed in. {SIGN_IN}")));
                }
                spawn(&self.program, &self.homes, &home::bots(&self.homes), &turn.folders.workspace, &[], None, Stdio::piped())?
            }
        };
        let speaker = Speaker::new(links.observer.clone());
        let link = RpcLink::new(child.stdin.take().expect("stdin is piped"), "Codex", false);
        let mut stderr = AbortOnDrop(tokio::spawn(read_stderr_tail(child.stderr.take().expect("stderr is piped"), 1500)));
        let heard = Arc::new(Mutex::new(Heard::default()));
        let (done_tx, done_rx) = mpsc::channel(4);
        let answering = serve::Answering { link: link.clone(), asker: Asker::new(turn, links), heard: heard.clone(), mode: turn.mode };
        let _reader = AbortOnDrop(tokio::spawn(read(child.stdout.take().expect("stdout is piped"), answering, speaker.clone(), done_tx)));

        let ended = self.converse(turn, links, &link, done_rx, session).await;
        let heard = std::mem::take(&mut *heard.lock().unwrap_or_else(|e| e.into_inner()));
        let problem = match ended {
            Ok((status, None)) if status == "completed" => {
                let usage = heard.usage.unwrap_or_else(|| EngineUsage::guess(turn.last_user_text().len(), speaker.text().len()));
                speaker.usage(usage);
                return Ok(EngineOutcome {
                    text: speaker.text(),
                    usage,
                    context: heard.context,
                    session: session.lock().unwrap_or_else(|e| e.into_inner()).clone(),
                    model: turn.model.clone(),
                    stop_reason: Some(status),
                    ..EngineOutcome::default()
                });
            }
            Ok((status, problem)) => problem.or(heard.problem).unwrap_or_else(|| format!("Codex stopped ({status})")),
            Err(problem) => heard.problem.unwrap_or(problem),
        };
        let _ = child.start_kill();
        let tail = tokio::time::timeout(Duration::from_secs(2), &mut stderr.0).await.ok().and_then(Result::ok).unwrap_or_default();
        Err(self.explain(&problem, &tail))
    }

    /// The handshake, the thread and the turn: how it ended, and the error Codex gave, if any.
    async fn converse(&self, turn: &EngineTurn, links: &TurnLinks, link: &RpcLink, mut done: mpsc::Receiver<Value>, session: &Mutex<Option<EngineSession>>) -> Result<(String, Option<String>), String> {
        initialize(link).await?;
        let (sandbox, approval) = policy(turn.mode);
        let settings = json!({
            "cwd": turn.folders.workspace,
            "approvalPolicy": approval,
            "sandbox": sandbox,
            "developerInstructions": turn.instructions,
            "config": self.config(turn),
        });
        let mine = if self.plan.is_some() { crate::CHATGPT } else { crate::CODEX };
        let mut thread = None;
        if let Some(saved) = turn.session.as_ref().filter(|s| s.engine_id == mine) {
            let mut resume = settings.clone();
            resume["threadId"] = json!(saved.id);
            // One it no longer has is started again below, told the chat so far.
            if let Ok(resumed) = link.call("thread/resume", resume, Some(START_TIME)).await {
                thread = Some(resumed["thread"]["id"].as_str().unwrap_or(&saved.id).to_string());
            }
        }
        let text = if thread.is_some() { resumed_prompt(turn) } else { first_prompt(turn, false) };
        let thread = match thread {
            Some(id) => id,
            None => {
                let mut start = settings;
                start["serviceName"] = json!("catbot");
                if !turn.model.is_empty() {
                    start["model"] = json!(turn.model);
                }
                let made = link.call("thread/start", start, Some(START_TIME)).await?;
                made["thread"]["id"].as_str().map(str::to_string).ok_or("Codex made no thread")?
            }
        };
        *session.lock().unwrap_or_else(|e| e.into_inner()) = Some(EngineSession { engine_id: mine.into(), id: thread.clone() });

        // Codex takes pictures as files; these go with the turn.
        let (_pictures, files) = pictures(turn).map_err(|e| format!("Catbot couldn't hand over the pictures: {e}"))?;
        let mut input = vec![json!({ "type": "text", "text": text })];
        input.extend(files.iter().map(|p| json!({ "type": "localImage", "path": p })));
        let mut ask = json!({ "threadId": thread, "input": input });
        if !turn.model.is_empty() {
            ask["model"] = json!(turn.model);
        }
        if let Some(effort) = turn.effort.as_deref().filter(|e| !e.is_empty()) {
            ask["effort"] = json!(effort);
        }
        let started = link.call("turn/start", ask, Some(START_TIME)).await?;
        let id = started["turn"]["id"].as_str().unwrap_or_default().to_string();
        let _open = (!id.is_empty()).then(|| {
            let (link, thread, id) = (link.clone(), thread.clone(), id.clone());
            links.steering.open(move |text| {
                let (link, ask) = (link.clone(), json!({ "threadId": thread, "input": [{ "type": "text", "text": text }], "expectedTurnId": id }));
                async move { link.call("turn/steer", ask, Some(STEER_TIME)).await.is_ok() }
            })
        });
        while let Some(finished) = done.recv().await {
            let ended = &finished["turn"];
            if !id.is_empty() && ended["id"].as_str().is_some_and(|t| t != id) {
                continue;
            }
            return Ok((ended["status"].as_str().unwrap_or("completed").to_string(), ended["error"]["message"].as_str().map(str::to_string)));
        }
        Err("Codex stopped before the turn finished".into())
    }

    /// The folders Codex may write in besides the bot's own, the network, and Catbot's tools.
    fn config(&self, turn: &EngineTurn) -> Value {
        let mut config = json!({ "sandbox_workspace_write": { "writable_roots": turn.folders.writable, "network_access": true } });
        if let Some(server) = tools_server(self.helper.as_ref(), turn.tools_door.as_ref(), true) {
            let mut entry = match &server {
                ToolsServer::Stdio { .. } => server.for_config(),
                ToolsServer::Http { url, key } => json!({ "url": url, "http_headers": { "Authorization": format!("Bearer {key}") } }),
            };
            entry["tool_timeout_sec"] = json!(engine_bridge::TOOL_WAIT.as_secs());
            config["mcp_servers"] = json!({ server.name(): entry });
        }
        config
    }

    /// A failure, with how to put it right.
    fn explain(&self, problem: &str, stderr: &str) -> EngineFailure {
        let problem = problem.trim_end_matches('.');
        let mut message = if problem.starts_with("Codex") { format!("{problem}.") } else { format!("Codex didn't finish: {problem}.") };
        let said = stderr.lines().rfind(|l| !l.trim().is_empty()).unwrap_or_default().trim();
        if !said.is_empty() && !problem.contains(said) {
            message.push_str(&format!(" It said: {said}"));
        }
        let kind = kind_of(&format!("{problem} {said}"));
        if kind == FailureKind::NotSignedIn || says_sign_in(problem) {
            message.push_str(&format!(" {}", if self.plan.is_some() { plan::SIGN_IN } else { SIGN_IN }));
        }
        EngineFailure::new(kind, message)
    }
}

fn pictures(turn: &EngineTurn) -> std::io::Result<(Option<PrivateDir>, Vec<PathBuf>)> {
    if turn.images.is_empty() {
        return Ok((None, Vec::new()));
    }
    let dir = PrivateDir::new()?;
    let mut files = Vec::new();
    for (n, image) in turn.images.iter().enumerate() {
        // Named by Catbot: a picture's own name could lead out of the folder.
        let kind = image.mime.strip_prefix("image/").filter(|k| k.chars().all(|c| c.is_ascii_alphanumeric())).unwrap_or("png");
        let file = dir.path().join(format!("picture-{}.{kind}", n + 1));
        engine_kit::write_private(&file, &image.bytes)?;
        files.push(file);
    }
    Ok((Some(dir), files))
}

async fn read(stdout: ChildStdout, answering: serve::Answering, speaker: Speaker, done: mpsc::Sender<Value>) {
    let mut lines = BufReader::new(stdout).lines();
    // Its questions, each in a task of its own so its updates keep coming; dropped with this one.
    let mut open = tokio::task::JoinSet::new();
    while let Ok(Some(line)) = lines.next_line().await {
        while open.try_join_next().is_some() {}
        let Ok(message) = serde_json::from_str::<Value>(line.trim()) else { continue };
        if answering.link.answered(&message) {
            continue;
        }
        let method = message["method"].as_str().unwrap_or_default().to_string();
        let params = message["params"].clone();
        match message.get("id").cloned() {
            Some(id) => {
                let answering = answering.clone();
                open.spawn(async move { answering.serve(&method, &id, &params).await });
            }
            None if method == "turn/completed" => {
                let _ = done.send(params).await;
            }
            None => notice(&method, &params, &speaker, &answering.heard),
        }
    }
    answering.link.closed();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ask_means_read_only() {
        assert_eq!(policy(ApprovalMode::Default), ("read-only", "untrusted"));
        assert_eq!(policy(ApprovalMode::AcceptEdits), ("workspace-write", "untrusted"));
        assert_eq!(policy(ApprovalMode::BypassPermissions), ("danger-full-access", "never"));
    }
}
