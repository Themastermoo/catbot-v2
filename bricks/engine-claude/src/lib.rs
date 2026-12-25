//! `engine.turn/v1` on Claude Code.

mod args;
mod listen;
mod locate;

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use engine_bridge::{Broker, Helper, tools_server};
use engine_kit::{AbortOnDrop, Asker, Homes, PrivateDir, Speaker, command, first_prompt, kind_of, read_stderr_tail, resumed_prompt, until_cancelled, write_private};
use engine_port::{ApprovalMode, EngineDriver, EngineFailure, EngineOutcome, EngineSession, EngineTurn, FailureKind, TurnLinks};
use serde_json::json;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

pub use locate::{locate, signed_in, subscription};

pub const ENGINE_ID: &str = "claude";
/// Past this many bytes the instructions go in a file: a command line holds far less.
const LONG_PROMPT: usize = 8_000;
/// How long the program has to exit after its last answer.
const EXIT_TIME: Duration = Duration::from_secs(5);

pub struct ClaudeDriver {
    /// The program and any leading arguments ([`locate`]).
    program: Vec<PathBuf>,
    homes: Homes,
    helper: Option<Helper>,
}

impl ClaudeDriver {
    pub fn new(program: Vec<PathBuf>, homes: Homes, helper: Option<Helper>) -> Self {
        Self { program, homes, helper }
    }

    async fn run(&self, turn: &EngineTurn, links: &TurnLinks, resume: Option<String>, session: &Mutex<Option<EngineSession>>) -> Result<EngineOutcome, EngineFailure> {
        let failed = |why: String| EngineFailure::new(FailureKind::Failed, why);
        let (program, leading) = self.program.split_first().ok_or_else(|| EngineFailure::new(FailureKind::NotInstalled, "Claude Code isn't installed."))?;
        let speaker = Speaker::new(links.observer.clone());

        // Files with the instructions or a key, in a folder that goes with the turn.
        let private = PrivateDir::new().map_err(|e| failed(format!("Catbot couldn't make a private folder: {e}")))?;
        let long = turn.instructions.len() > LONG_PROMPT;
        let prompt_file = private.path().join("instructions.md");
        if long {
            write_private(&prompt_file, turn.instructions.as_bytes()).map_err(|e| failed(format!("Catbot couldn't write the bot's instructions: {e}")))?;
        }
        let mut args = args::args(turn, resume.as_deref(), long.then_some(prompt_file.as_path()));
        let _broker = match &self.helper {
            // No tools and nobody to ask.
            _ if turn.bare => None,
            Some(helper) => {
                let broker = Broker::start(helper, Asker::new(turn, links), turn.tools_door.as_ref()).map_err(|e| failed(format!("Catbot couldn't open its approvals: {e}")))?;
                args.extend(broker.claude_args());
                Some(broker)
            }
            None => {
                if let Some(server) = tools_server(None, turn.tools_door.as_ref(), true) {
                    let config = private.path().join("mcp.json");
                    let servers = json!({ "mcpServers": { server.name(): server.for_config() } });
                    write_private(&config, servers.to_string().as_bytes()).map_err(|e| failed(format!("Catbot couldn't write its tools' config: {e}")))?;
                    args.extend(["--mcp-config".into(), config.to_string_lossy().into_owned(), "--allowedTools".into(), format!("mcp__{}", server.name())]);
                }
                if !matches!(turn.mode, ApprovalMode::BypassPermissions | ApprovalMode::Plan) {
                    speaker.notice("Catbot can't ask you for approvals here, so Claude Code refuses each step that needs a yes.");
                }
                None
            }
        };

        let mut start = command(program, &self.homes);
        start.args(leading).args(args).current_dir(&turn.folders.workspace);
        // The subscription wins over a stray key, which would bill what the plan covers.
        if subscription(&self.homes) {
            start.env_remove("ANTHROPIC_API_KEY");
        }
        start.env("MCP_TOOL_TIMEOUT", engine_bridge_wait().to_string());
        let mut child = start.spawn().map_err(|e| {
            let kind = if e.kind() == std::io::ErrorKind::NotFound && program.is_absolute() && !program.exists() { FailureKind::NotInstalled } else { FailureKind::Failed };
            EngineFailure::new(kind, format!("Couldn't start Claude Code: {e}"))
        })?;
        let mut stdin = child.stdin.take().expect("stdin is piped");
        let mut text = if resume.is_some() { resumed_prompt(turn) } else { first_prompt(turn, false) };
        if turn.bare {
            // Claude Code puts a file named as `@path` into the question, tools or not.
            text = text.replace('@', args::OTHER_AT);
        }
        let first = stdin.write_all(args::user_line(&text, &turn.images).as_bytes()).await;
        let input = Arc::new(tokio::sync::Mutex::new(Some(stdin)));
        let steered = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let _open = {
            let (input, steered) = (input.clone(), steered.clone());
            links.steering.open(move |text| {
                let (input, steered) = (input.clone(), steered.clone());
                async move {
                    let mut held = input.lock().await;
                    let Some(stdin) = held.as_mut() else { return false };
                    let line = args::user_line(&text, &[]);
                    let taken = stdin.write_all(line.as_bytes()).await.is_ok() && stdin.flush().await.is_ok();
                    if taken {
                        steered.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    }
                    taken
                }
            })
        };

        let mut stderr = AbortOnDrop(tokio::spawn(read_stderr_tail(child.stderr.take().expect("stderr is piped"), 2000)));
        let mut lines = BufReader::new(child.stdout.take().expect("stdout is piped")).lines();
        let mut heard = listen::Heard::default();
        if first.is_ok() {
            loop {
                // Each steer may bring one more answer; with none owed, it only has to exit.
                let owed = heard.results <= steered.load(std::sync::atomic::Ordering::Relaxed);
                let next = if owed { Ok(lines.next_line().await) } else { tokio::time::timeout(EXIT_TIME, lines.next_line()).await };
                let Ok(Ok(Some(line))) = next else { break };
                let results = heard.results;
                listen::line(&line, &mut heard, &speaker);
                if let Some(id) = heard.session.clone() {
                    *session.lock().unwrap_or_else(|e| e.into_inner()) = Some(EngineSession { engine_id: ENGINE_ID.into(), id });
                }
                if heard.results > results {
                    // End of input: it answers what it already has, a steer included, and exits.
                    input.lock().await.take();
                }
            }
        }
        input.lock().await.take();
        if heard.ok && speaker.text().trim().is_empty() {
            speaker.whole(heard.result.as_deref().unwrap_or_default());
        }
        if !heard.ok {
            let tail = tokio::time::timeout(Duration::from_secs(3), &mut stderr.0).await.ok().and_then(Result::ok).unwrap_or_default();
            let why = heard.why(&tail);
            return Err(EngineFailure::new(kind_of(&why), why));
        }
        let usage = heard.usage.unwrap_or_else(|| engine_port::EngineUsage::guess(text.len(), speaker.text().len()));
        speaker.usage(usage);
        let said = speaker.text();
        Ok(EngineOutcome {
            text: if turn.bare { said.replace(args::OTHER_AT, "@") } else { said },
            tool_calls: Vec::new(),
            usage,
            context: heard.context,
            session: session.lock().unwrap_or_else(|e| e.into_inner()).clone(),
            model: heard.model.unwrap_or_else(|| turn.model.clone()),
            stop_reason: heard.stop_reason,
            cost_usd: heard.cost_usd,
            pictures_left_out: false,
        })
    }
}

/// How long Claude Code waits for a tool, in milliseconds: the person may be asked in between.
fn engine_bridge_wait() -> u128 {
    engine_bridge::TOOL_WAIT.as_millis()
}

#[async_trait]
impl EngineDriver for ClaudeDriver {
    fn engine_id(&self) -> &str {
        ENGINE_ID
    }

    async fn run_turn(&self, turn: EngineTurn, links: TurnLinks) -> Result<EngineOutcome, EngineFailure> {
        let session = Mutex::new(None);
        let resume = turn.session.as_ref().filter(|s| s.engine_id == ENGINE_ID).map(|s| s.id.clone());
        let work = async {
            let first = self.run(&turn, &links, resume.clone(), &session).await;
            match first {
                // It no longer has that conversation: a new one, told the chat so far.
                Err(failure) if resume.is_some() && failure.message.contains("No conversation found") => {
                    session.lock().unwrap_or_else(|e| e.into_inner()).take();
                    self.run(&turn, &links, None, &session).await
                }
                other => other,
            }
        };
        let done = until_cancelled(&links.cancel, work).await.unwrap_or_else(|| Err(EngineFailure::cancelled()));
        done.map_err(|failure| failure.with_session(session.lock().unwrap_or_else(|e| e.into_inner()).take()))
    }
}
