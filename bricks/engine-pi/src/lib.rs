//! `engine.turn/v1` on Pi, the open pi coding agent.

mod hear;
mod models;

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Mutex;
use std::time::Duration;

use async_trait::async_trait;
use base64::Engine as _;
use engine_bridge::{Helper, tools_server};
use engine_kit::{AbortOnDrop, Asker, Homes, Speaker, Workspace, command, first_prompt, kind_of, read_stderr_tail, resumed_prompt, until_cancelled};
use engine_port::{ApprovalMode, EngineDriver, EngineFailure, EngineOutcome, EngineSession, EngineTurn, EngineUsage, FailureKind, TurnLinks};
use serde_json::json;

pub use models::{PiModel, models, signed_in};

pub const ENGINE_ID: &str = "pi";
const EXTENSION: &str = include_str!("catbot-pi.ts");
const SET_UP: &str = "Set Pi up on this computer: run `pi auth login`, then pick a model in this bot's settings.";

pub struct PiDriver {
    program: PathBuf,
    homes: Homes,
    helper: Option<Helper>,
}

/// The extension's word for an approval level.
fn mode_word(mode: ApprovalMode) -> &'static str {
    match mode {
        ApprovalMode::BypassPermissions => "full",
        ApprovalMode::AcceptEdits | ApprovalMode::Auto => "edits",
        ApprovalMode::Plan => "plan",
        ApprovalMode::Default => "ask",
    }
}

/// Folders as the extension compares them: links followed.
fn real(folders: &[PathBuf]) -> String {
    json!(folders.iter().map(|f| f.canonicalize().unwrap_or_else(|_| f.clone())).collect::<Vec<_>>()).to_string()
}

/// Whether Pi still has a session: its file's name has the id in it.
fn has_session(folder: &Path, id: &str) -> bool {
    std::fs::read_dir(folder).is_ok_and(|all| all.flatten().any(|f| f.file_name().to_string_lossy().contains(id)))
}

impl PiDriver {
    pub fn new(program: PathBuf, homes: Homes, helper: Option<Helper>) -> Self {
        Self { program, homes, helper }
    }

    async fn run(&self, turn: &EngineTurn, links: &TurnLinks, session: &Mutex<Option<EngineSession>>) -> Result<EngineOutcome, EngineFailure> {
        let speaker = Speaker::new(links.observer.clone());
        let ours = self.homes.agent(ENGINE_ID);
        // A bot's id is Catbot's own, but a folder's name takes no chances.
        let bot: String = turn.bot_id.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' { c } else { '_' }).collect();
        let folder = ours.join("bots").join(bot);
        let (sessions, instructions, extension) = (folder.join("sessions"), folder.join("instructions.md"), ours.join("catbot-pi.ts"));
        let written = std::fs::create_dir_all(&sessions).and_then(|_| std::fs::write(&instructions, &turn.instructions)).and_then(|_| {
            let there = std::fs::read_to_string(&extension).is_ok_and(|text| text == EXTENSION);
            if there { Ok(()) } else { std::fs::write(&extension, EXTENSION) }
        });
        // Without the extension Pi would ask nobody, so it doesn't start.
        written.map_err(|e| EngineFailure::new(FailureKind::Failed, format!("Catbot couldn't write its files for Pi: {e}")))?;

        let saved = turn.session.as_ref().filter(|s| s.engine_id == ENGINE_ID && has_session(&sessions, &s.id));
        let id = saved.map(|s| s.id.clone()).unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        let message = if saved.is_some() { resumed_prompt(turn) } else { first_prompt(turn, false) };
        let server = tools_server(self.helper.as_ref(), turn.tools_door.as_ref(), false);
        if server.is_none() && turn.tools_door.is_some() {
            speaker.notice("Catbot's tools can't reach Pi here, so it goes on without them.");
        }

        let mut start = command(&self.program, &self.homes);
        start.args(["--mode", "rpc", "--no-approve", "--session-dir"]).arg(&sessions).args(["--session-id", &id]);
        start.arg("-e").arg(&extension).arg("--append-system-prompt").arg(&instructions);
        if !turn.model.is_empty() {
            start.args(["--model", &turn.model]);
        }
        if let Some(effort) = turn.effort.as_deref().filter(|e| !e.is_empty()) {
            start.args(["--thinking", effort]);
        }
        start
            .env("CATBOT_PI_MODE", mode_word(turn.mode))
            .env("CATBOT_PI_ROOTS", real(&Workspace::new(&turn.folders).roots))
            .env("CATBOT_PI_READ_ONLY", real(&turn.folders.read_only))
            .env("CATBOT_PI_MCP", server.map(|s| s.for_config().to_string()).unwrap_or_default())
            .env("PI_SKIP_VERSION_CHECK", "1")
            .current_dir(&turn.folders.workspace);
        let mut child = start.spawn().map_err(|e| {
            let kind = if self.program.is_file() { FailureKind::Failed } else { FailureKind::NotInstalled };
            EngineFailure::new(kind, format!("Couldn't start Pi: {e}"))
        })?;
        *session.lock().unwrap_or_else(|e| e.into_inner()) = Some(EngineSession { engine_id: ENGINE_ID.into(), id: id.clone() });
        let mut stderr = AbortOnDrop(tokio::spawn(read_stderr_tail(child.stderr.take().expect("stderr is piped"), 1500)));
        let input = hear::Input::new(child.stdin.take().expect("stdin is piped"));

        let mut prompt = json!({ "id": hear::PROMPT, "type": "prompt", "message": message });
        if !turn.images.is_empty() {
            let encode = |b: &[u8]| base64::engine::general_purpose::STANDARD.encode(b);
            prompt["images"] = turn.images.iter().map(|i| json!({ "type": "image", "data": encode(&i.bytes), "mimeType": i.mime })).collect();
        }
        let mut heard = hear::Heard::default();
        let ended = match input.send(prompt).await {
            Ok(()) => hear::listen(child.stdout.take().expect("stdout is piped"), &input, &speaker, &Asker::new(turn, links), &mut heard).await,
            Err(problem) => Err(problem),
        };
        // It ends when its input closes.
        input.close().await;
        let _ = tokio::time::timeout(Duration::from_secs(5), child.wait()).await;
        let _ = child.start_kill();

        let problem = match ended {
            Err(problem) => Some(problem),
            Ok(()) if heard.stop.as_deref() == Some("error") => Some(heard.errors.pop().unwrap_or_else(|| "it gave no reason".into())),
            Ok(()) => None,
        };
        if let Some(problem) = problem {
            let tail = tokio::time::timeout(Duration::from_secs(2), &mut stderr.0).await.ok().and_then(Result::ok).unwrap_or_default();
            return Err(explain(&problem, &tail));
        }
        let usage = heard.usage.unwrap_or_else(|| EngineUsage::guess(turn.last_user_text().len(), speaker.text().len()));
        speaker.usage(usage);
        Ok(EngineOutcome {
            text: speaker.text(),
            usage,
            session: Some(EngineSession { engine_id: ENGINE_ID.into(), id }),
            model: turn.model.clone(),
            stop_reason: heard.stop,
            ..EngineOutcome::default()
        })
    }
}

/// A failure, with how to put it right.
fn explain(problem: &str, stderr: &str) -> EngineFailure {
    let problem = problem.trim_end_matches('.');
    let said = stderr.lines().rfind(|l| !l.trim().is_empty()).unwrap_or_default().trim();
    let mut message = format!("Pi didn't finish: {problem}.");
    if !said.is_empty() && !problem.contains(said) {
        message.push_str(&format!(" It said: {said}"));
    }
    let lower = format!("{problem} {said}").to_lowercase();
    let kind = if lower.contains("no model") { FailureKind::NotSignedIn } else { kind_of(&lower) };
    if kind == FailureKind::NotSignedIn {
        message.push_str(&format!(" {SET_UP}"));
    }
    EngineFailure::new(kind, message)
}

/// Pi, for a short question outside a turn.
fn quiet(program: &Path, homes: &Homes) -> tokio::process::Command {
    let mut ask = command(program, homes);
    ask.env("PI_SKIP_VERSION_CHECK", "1").env("PI_OFFLINE", "1").stdin(Stdio::null());
    ask
}

#[async_trait]
impl EngineDriver for PiDriver {
    fn engine_id(&self) -> &str {
        ENGINE_ID
    }

    async fn run_turn(&self, turn: EngineTurn, links: TurnLinks) -> Result<EngineOutcome, EngineFailure> {
        let session = Mutex::new(None);
        let done = until_cancelled(&links.cancel, self.run(&turn, &links, &session)).await.unwrap_or_else(|| Err(EngineFailure::cancelled()));
        done.map_err(|failure| failure.with_session(session.lock().unwrap_or_else(|e| e.into_inner()).take()))
    }
}
