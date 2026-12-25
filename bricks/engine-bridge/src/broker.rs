//! The turn's end: takes the helper's questions, puts them to the person, sends the answers back.

use std::path::Path;
use std::time::Duration;

use engine_kit::{AbortOnDrop, Asker, Decision, PrivateDir, REFUSED_NEXT_STEP, write_private};
use engine_port::ToolsDoor;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};

use crate::tools::env_of;
use crate::{Helper, door};

/// The server's name in a program's config; its tools appear as `mcp__catbot__…`.
pub const SERVER_NAME: &str = "catbot";
/// The tool Claude Code calls for a yes or no.
pub const PROMPT_TOOL: &str = "mcp__catbot__approve";
/// What the bot is told when nobody could be asked.
const UNREACHABLE: &str = "Catbot could not ask the person to approve this step. Skip it, and say in your reply what you wanted to do and why, so the person can decide.";

/// A private folder with the socket and the MCP config that points Claude Code at the helper.
/// Dropping it closes the socket and removes the folder.
pub struct Broker {
    dir: PrivateDir,
    _task: AbortOnDrop<()>,
}

impl Broker {
    pub fn start(helper: &Helper, asker: Asker, tools: Option<&ToolsDoor>) -> std::io::Result<Self> {
        let dir = PrivateDir::new()?;
        let (socket, mut listener) = door::open(dir.path())?;
        let (command, args) = helper.command(&socket.to_string_lossy());
        let mut server = json!({ "command": command, "args": args });
        if let Some(tools) = tools {
            server["env"] = env_of(tools).into_iter().map(|(k, v)| (k, json!(v))).collect::<serde_json::Map<_, _>>().into();
        }
        // It holds the turn's key, so only this user may read it.
        write_private(&dir.path().join("mcp.json"), json!({ "mcpServers": { SERVER_NAME: server } }).to_string().as_bytes())?;
        let task = AbortOnDrop(tokio::spawn(async move {
            // Dropped with this task, and the questions with it.
            let mut open = tokio::task::JoinSet::new();
            loop {
                tokio::select! {
                    stream = door::accept(&mut listener) => match stream {
                        Some(stream) => { open.spawn(answer(stream, asker.clone())); }
                        None => return,
                    },
                    Some(_) = open.join_next(), if !open.is_empty() => {}
                }
            }
        }));
        Ok(Self { dir, _task: task })
    }

    pub fn dir(&self) -> &Path {
        self.dir.path()
    }

    /// The arguments that send Claude Code's questions here.
    pub fn claude_args(&self) -> Vec<String> {
        let config = self.dir.path().join("mcp.json").to_string_lossy().into_owned();
        ["--mcp-config".into(), config, "--permission-prompt-tool".into(), PROMPT_TOOL.into(), "--allowedTools".into(), format!("mcp__{SERVER_NAME}")].to_vec()
    }
}

/// One question on one connection. When the program gives up (it closes the connection), the
/// question is dropped too.
async fn answer(stream: impl AsyncRead + AsyncWrite, asker: Asker) {
    let (read, mut write) = tokio::io::split(stream);
    let mut lines = BufReader::new(read).lines();
    let Ok(Some(line)) = lines.next_line().await else { return };
    let Ok(ask) = serde_json::from_str::<Value>(&line) else { return };
    let decision = tokio::select! {
        decision = asker.ask(ask["tool"].as_str().unwrap_or("tool"), &ask["input"]) => decision,
        _ = lines.next_line() => return,
    };
    let answer = match decision {
        Decision::Allow => json!({ "behavior": "allow" }),
        Decision::Deny(why) => json!({ "behavior": "deny", "message": why }),
        Decision::Answer(answers) => json!({ "behavior": "answer", "answers": answers }),
    };
    let _ = write.write_all(format!("{answer}\n").as_bytes()).await;
    let _ = write.flush().await;
}

/// The helper's end: asks over a connection of its own, and turns the answer into what Claude Code
/// expects from its permission tool. Anything but a clear yes is a refusal.
pub async fn ask(socket: &Path, tool: &str, input: Value) -> Value {
    let answer = put(socket, tool, &input).await.unwrap_or(Value::Null);
    match answer["behavior"].as_str() {
        Some("allow") => json!({ "behavior": "allow", "updatedInput": input }),
        // A bare allow would run the question with nobody to answer it: the answers go in its input.
        Some("answer") => {
            let mut input = input;
            input["answers"] = answer["answers"].clone();
            json!({ "behavior": "allow", "updatedInput": input })
        }
        Some("deny") => {
            let said = answer["message"].as_str().map(str::trim).filter(|m| !m.is_empty()).unwrap_or("The person refused this step.");
            let stop = if said.ends_with(['.', '!', '?']) { "" } else { "." };
            json!({ "behavior": "deny", "message": format!("{said}{stop}{REFUSED_NEXT_STEP}") })
        }
        _ => json!({ "behavior": "deny", "message": UNREACHABLE }),
    }
}

async fn put(socket: &Path, tool: &str, input: &Value) -> Option<Value> {
    // A few quick tries ride out a turn that is still starting.
    for pause in [0, 200, 800] {
        tokio::time::sleep(Duration::from_millis(pause)).await;
        let Some(stream) = door::connect(socket).await else { continue };
        let (read, mut write) = tokio::io::split(stream);
        write.write_all(format!("{}\n", json!({ "tool": tool, "input": input })).as_bytes()).await.ok()?;
        let line = BufReader::new(read).lines().next_line().await.ok()??;
        return serde_json::from_str(&line).ok();
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use engine_port::{EngineTurn, TurnLinks};
    use std::sync::Arc;
    use turn_port::{ApprovalAnswer, ApprovalAsk, ApprovalAskPort, NoObserver};

    struct OnlyLs;
    #[async_trait]
    impl ApprovalAskPort for OnlyLs {
        async fn ask(&self, ask: ApprovalAsk) -> ApprovalAnswer {
            if ask.detail == "ls" { ApprovalAnswer::AllowOnce } else { ApprovalAnswer::Deny { reason: Some("Not that".into()) } }
        }
    }

    #[tokio::test]
    async fn questions_cross_the_socket_and_a_closed_turn_refuses() {
        let (_stop, cancel) = tokio::sync::watch::channel(false);
        let turn = EngineTurn::new(uuid::Uuid::new_v4(), "bot", "/tmp");
        let asker = Asker::new(&turn, &TurnLinks::new(Arc::new(NoObserver), Arc::new(OnlyLs), cancel));
        let broker = Broker::start(&Helper::at("unused"), asker, None).unwrap();
        let socket = broker.dir().join(if cfg!(unix) { "approve.sock" } else { "approve.door" });
        assert_eq!(ask(&socket, "Bash", json!({ "command": "ls" })).await["behavior"], "allow");
        let refused = ask(&socket, "Bash", json!({ "command": "rm x" })).await;
        assert!(refused["behavior"] == "deny" && refused["message"].as_str().unwrap().starts_with("Not that. Do not try another way"), "{refused}");
        drop(broker);
        assert_eq!(ask(&socket, "Bash", json!({ "command": "ls" })).await["behavior"], "deny");
        assert!(!socket.exists());
    }
}
