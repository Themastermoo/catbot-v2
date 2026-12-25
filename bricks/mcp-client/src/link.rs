//! One server's connection, whichever way it is reached.

use std::time::Duration;

use serde_json::{Value, json};
use thiserror::Error;

use crate::http::HttpLink;
use crate::stdio::StdioLink;

/// The protocol Catbot asks for. A server may answer with an older one it knows.
pub(crate) const PROTOCOL: &str = "2025-06-18";
/// The longest answer read from a server, so a broken one can't fill the memory.
pub(crate) const MOST_BYTES: usize = 16 * 1024 * 1024;

/// How a server is reached, with its keys filled in. Never sent to a page or a bot.
#[derive(Clone, PartialEq, Eq)]
pub enum Reach {
    Command { program: String, args: Vec<String>, env: Vec<(String, String)> },
    Http { url: String, headers: Vec<(String, String)> },
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum LinkError {
    /// The connection is gone. `sent` says the request may have reached the server, so asking
    /// again could do the work twice.
    #[error("{why}")]
    Gone { why: String, sent: bool },
    #[error("it didn't answer within {0} seconds")]
    TimedOut(u64),
    /// The server answered with an error, in its own words.
    #[error("{0}")]
    Refused(String),
    #[error("{0}")]
    Failed(String),
}

pub(crate) enum Link {
    Command(Box<StdioLink>),
    Http(HttpLink),
}

impl Link {
    /// Starts the connection and greets the server.
    pub async fn open(reach: &Reach) -> Result<Link, LinkError> {
        let link = match reach {
            Reach::Command { program, args, env } => Link::Command(Box::new(StdioLink::start(program, args, env)?)),
            Reach::Http { url, headers } => Link::Http(HttpLink::new(url, headers)?),
        };
        let hello = json!({
            "protocolVersion": PROTOCOL,
            "capabilities": {},
            "clientInfo": { "name": "catbot", "version": env!("CARGO_PKG_VERSION") },
        });
        // Generous: a command may still be fetching itself (npx, uvx) the first time.
        let said = link.ask("initialize", hello, Duration::from_secs(60)).await?;
        if let (Link::Http(h), Some(version)) = (&link, said["protocolVersion"].as_str()) {
            h.speak(version);
        }
        link.tell("notifications/initialized", json!({})).await?;
        Ok(link)
    }

    /// A request's result. Dropping the future, or running out of time, cancels it at the server.
    pub async fn ask(&self, method: &str, params: Value, limit: Duration) -> Result<Value, LinkError> {
        let work = async {
            match self {
                Link::Command(l) => l.ask(method, params).await,
                Link::Http(l) => l.ask(method, params).await,
            }
        };
        let answer = tokio::time::timeout(limit, work).await.map_err(|_| LinkError::TimedOut(limit.as_secs()))??;
        if let Some(error) = answer.get("error") {
            return Err(LinkError::Refused(error["message"].as_str().unwrap_or("it refused").chars().take(2000).collect()));
        }
        Ok(answer["result"].clone())
    }

    async fn tell(&self, method: &str, params: Value) -> Result<(), LinkError> {
        let msg = json!({ "jsonrpc": "2.0", "method": method, "params": params });
        match self {
            Link::Command(l) => l.tell(&msg),
            Link::Http(l) => l.tell(&msg).await,
        }
    }

    pub fn is_gone(&self) -> bool {
        matches!(self, Link::Command(l) if l.is_gone())
    }

    /// Whether the server said its tools changed since this was last asked.
    pub fn take_tools_changed(&self) -> bool {
        match self {
            Link::Command(l) => l.tools_changed.swap(false, std::sync::atomic::Ordering::SeqCst),
            Link::Http(l) => l.tools_changed.swap(false, std::sync::atomic::Ordering::SeqCst),
        }
    }

    /// Says goodbye: ends an HTTP session. A command stops when its link is dropped.
    pub async fn close(&self) {
        if let Link::Http(l) = self {
            l.end().await;
        }
    }
}

/// The answer to a request the server makes of Catbot: a ping is answered, anything else isn't on offer.
pub(crate) fn answer_to(request: &Value) -> Value {
    if request["method"] == "ping" {
        json!({ "jsonrpc": "2.0", "id": request["id"], "result": {} })
    } else {
        json!({ "jsonrpc": "2.0", "id": request["id"], "error": { "code": -32601, "message": "Catbot doesn't offer that" } })
    }
}

pub(crate) fn cancelled(id: u64) -> Value {
    json!({ "jsonrpc": "2.0", "method": "notifications/cancelled", "params": { "requestId": id, "reason": "stopped" } })
}
