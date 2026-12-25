//! A program started and introduced: what a turn, a list of models and a sign-in begin with.

use std::path::Path;
use std::time::Duration;

use engine_kit::{AbortOnDrop, RpcLink, command, kind_of, read_stderr_tail};
use engine_port::{ApprovalMode, EngineFailure, FailureKind};
use serde_json::{Value, json};
use tokio::process::{Child, ChildStdout};

use crate::Agent;

pub const START_TIME: Duration = Duration::from_secs(90);

pub struct Talk {
    pub link: RpcLink,
    child: Child,
    stderr: AbortOnDrop<String>,
}

impl Talk {
    /// Starts the program in `folder`; its output is the caller's to read.
    pub fn start(agent: &Agent, folder: &Path, mode: ApprovalMode, model: &str) -> Result<(Talk, ChildStdout), EngineFailure> {
        let env = agent.profile.env(&agent.homes).map_err(|e| EngineFailure::new(FailureKind::Failed, format!("Catbot couldn't make {}'s folder: {e}", agent.name)))?;
        let mut start = command(&agent.program, &agent.homes);
        start.args(agent.profile.args(&agent.homes, mode, model)).envs(env).current_dir(folder);
        let mut child = start.spawn().map_err(|e| {
            let kind = if agent.program.is_file() { FailureKind::Failed } else { FailureKind::NotInstalled };
            EngineFailure::new(kind, format!("Couldn't start {}: {e}", agent.name))
        })?;
        let link = RpcLink::new(child.stdin.take().expect("stdin is piped"), &agent.name, true);
        let stdout = child.stdout.take().expect("stdout is piped");
        let stderr = AbortOnDrop(tokio::spawn(read_stderr_tail(child.stderr.take().expect("stderr is piped"), 1500)));
        Ok((Talk { link, child, stderr }, stdout))
    }

    /// The handshake, and the program's own sign-in step where it has one.
    pub async fn introduce(&self, agent: &Agent, files: bool) -> Result<Value, String> {
        let hello = json!({
            "protocolVersion": 1,
            "clientInfo": { "name": "catbot", "version": env!("CARGO_PKG_VERSION") },
            "clientCapabilities": { "fs": { "readTextFile": files, "writeTextFile": files }, "terminal": false },
        });
        let init = self.link.call("initialize", hello, Some(START_TIME)).await?;
        let offers = |wanted: &str| init["authMethods"].as_array().is_some_and(|all| all.iter().any(|m| m["id"] == wanted));
        if let Some(method) = agent.profile.auth.iter().find(|m| offers(m)) {
            // Not the end if it fails: it may be signed in already, and says so if it isn't.
            let _ = self.link.call("authenticate", json!({ "methodId": method }), Some(START_TIME)).await;
        }
        Ok(init)
    }

    /// Stops the program, and says why it failed and how to put it right.
    pub async fn failed(mut self, agent: &Agent, problem: &str) -> EngineFailure {
        let _ = self.child.start_kill();
        let tail = tokio::time::timeout(Duration::from_secs(2), &mut self.stderr.0).await.ok().and_then(Result::ok).unwrap_or_default();
        explain(agent, problem, &tail)
    }
}

pub fn explain(agent: &Agent, problem: &str, stderr: &str) -> EngineFailure {
    let problem = problem.trim_end_matches('.');
    let said = stderr.lines().rfind(|l| !l.trim().is_empty()).unwrap_or_default().trim();
    let mut message = format!("{} didn't finish: {problem}.", agent.name);
    if !said.is_empty() && !problem.contains(said) {
        message.push_str(&format!(" It said: {said}"));
    }
    let kind = kind_of(&format!("{problem} {said}"));
    if kind == FailureKind::NotSignedIn {
        message.push_str(&format!(" Sign it in: {}", agent.sign_in));
    }
    EngineFailure::new(kind, message)
}
