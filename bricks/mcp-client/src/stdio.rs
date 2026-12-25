//! A server run as a command: one JSON message a line, over its input and output.

use std::collections::HashMap;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::{mpsc, oneshot};

use crate::link::{LinkError, MOST_BYTES, answer_to, cancelled};

/// What a command gets of Catbot's own environment: enough to run, and none of its keys. The
/// variables the person named for the app are added to these.
const PASSED_ON: &[&str] = &[
    "PATH", "HOME", "USER", "LOGNAME", "SHELL", "LANG", "LC_ALL", "TZ", "TMPDIR", "TERM", "DISPLAY", "WAYLAND_DISPLAY",
    "XDG_RUNTIME_DIR", "XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_CACHE_HOME", "DBUS_SESSION_BUS_ADDRESS", "SSL_CERT_FILE",
    "NODE_EXTRA_CA_CERTS", "HTTP_PROXY", "HTTPS_PROXY", "NO_PROXY",
];

type Waiting = Arc<Mutex<Option<HashMap<u64, oneshot::Sender<Value>>>>>;

pub(crate) struct StdioLink {
    to_server: mpsc::UnboundedSender<String>,
    /// Requests waiting for their answers; None once the server is gone.
    waiting: Waiting,
    next: AtomicU64,
    pub tools_changed: Arc<AtomicBool>,
    reader: tokio::task::JoinHandle<()>,
    // Dropping it stops the command.
    _child: Child,
}

impl StdioLink {
    pub fn start(program: &str, args: &[String], env: &[(String, String)]) -> Result<Self, LinkError> {
        let mut run = Command::new(program);
        run.args(args).env_clear().stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).kill_on_drop(true);
        for name in PASSED_ON {
            if let Some(value) = std::env::var_os(name) {
                run.env(name, value);
            }
        }
        run.envs(env.iter().map(|(n, v)| (n, v)));
        let mut child = run.spawn().map_err(|e| LinkError::Failed(format!("couldn't start {program}: {e}")))?;
        let (Some(mut stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
            return Err(LinkError::Failed("the command has no input or output".into()));
        };

        let (to_server, mut lines) = mpsc::unbounded_channel::<String>();
        tokio::spawn(async move {
            while let Some(line) = lines.recv().await {
                if stdin.write_all(line.as_bytes()).await.is_err() || stdin.flush().await.is_err() {
                    break;
                }
            }
        });

        let waiting: Waiting = Arc::new(Mutex::new(Some(HashMap::new())));
        let tools_changed = Arc::new(AtomicBool::new(false));
        let reader = tokio::spawn({
            let (waiting, changed, replies) = (Arc::clone(&waiting), Arc::clone(&tools_changed), to_server.downgrade());
            async move {
                let mut out = BufReader::new(stdout);
                while let Some(line) = next_line(&mut out).await {
                    let Ok(msg) = serde_json::from_slice::<Value>(&line) else { continue };
                    if msg.get("method").is_none() {
                        let waiter = msg["id"].as_u64().and_then(|id| waiting.lock().unwrap().as_mut()?.remove(&id));
                        if let Some(waiter) = waiter {
                            let _ = waiter.send(msg);
                        }
                    } else if !msg["id"].is_null() {
                        if let Some(tx) = replies.upgrade() {
                            let _ = tx.send(format!("{}\n", answer_to(&msg)));
                        }
                    } else if msg["method"] == "notifications/tools/list_changed" {
                        changed.store(true, Ordering::SeqCst);
                    }
                }
                // Dropping the waiters tells each request the server is gone.
                waiting.lock().unwrap().take();
            }
        });
        Ok(Self { to_server, waiting, next: AtomicU64::new(1), tools_changed, reader, _child: child })
    }

    pub fn is_gone(&self) -> bool {
        self.waiting.lock().unwrap().is_none()
    }

    pub fn tell(&self, msg: &Value) -> Result<(), LinkError> {
        self.to_server.send(format!("{msg}\n")).map_err(|_| LinkError::Gone { why: "the app stopped".into(), sent: false })
    }

    pub async fn ask(&self, method: &str, params: Value) -> Result<Value, LinkError> {
        let id = self.next.fetch_add(1, Ordering::SeqCst);
        let (tx, rx) = oneshot::channel();
        match self.waiting.lock().unwrap().as_mut() {
            Some(waiting) => waiting.insert(id, tx),
            None => return Err(LinkError::Gone { why: "the app stopped".into(), sent: false }),
        };
        let mut guard = CancelOnDrop { link: self, id, done: false };
        self.tell(&json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }))?;
        let answer = rx.await;
        guard.done = true;
        answer.map_err(|_| LinkError::Gone { why: "the app stopped before it answered".into(), sent: true })
    }
}

impl Drop for StdioLink {
    fn drop(&mut self) {
        self.reader.abort();
    }
}

/// Tells the server to stop a request nobody waits for any more.
struct CancelOnDrop<'a> {
    link: &'a StdioLink,
    id: u64,
    done: bool,
}

impl Drop for CancelOnDrop<'_> {
    fn drop(&mut self) {
        if self.done {
            return;
        }
        if let Some(waiting) = self.link.waiting.lock().unwrap().as_mut() {
            waiting.remove(&self.id);
        }
        let _ = self.link.tell(&cancelled(self.id));
    }
}

/// One line without its end; None when the output ended or a line is far too long.
async fn next_line(out: &mut (impl AsyncBufRead + Unpin)) -> Option<Vec<u8>> {
    let mut line = Vec::new();
    let read = out.take(MOST_BYTES as u64).read_until(b'\n', &mut line).await.ok()?;
    if read == 0 || (read == MOST_BYTES && !line.ends_with(b"\n")) {
        return None;
    }
    Some(line)
}
