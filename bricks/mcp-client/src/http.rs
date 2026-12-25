//! A server at a link: MCP's Streamable HTTP. Each request is a POST, answered with JSON or with
//! an event stream that carries the answer among other messages.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::StreamExt;
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use serde_json::{Value, json};

use crate::link::{LinkError, MOST_BYTES, PROTOCOL, answer_to, cancelled};

pub(crate) struct HttpLink {
    wire: Arc<Wire>,
    next: AtomicU64,
    pub tools_changed: Arc<AtomicBool>,
}

struct Wire {
    http: reqwest::Client,
    url: String,
    headers: HeaderMap,
    session: Mutex<Option<String>>,
    version: Mutex<String>,
}

impl HttpLink {
    pub fn new(url: &str, headers: &[(String, String)]) -> Result<Self, LinkError> {
        if !(url.starts_with("https://") || url.starts_with("http://")) {
            return Err(LinkError::Failed("a link starts with https://".into()));
        }
        let mut map = HeaderMap::new();
        for (name, value) in headers {
            let bad = |_| LinkError::Failed(format!("the header {name} can't be sent as it is"));
            let mut value = HeaderValue::from_str(value).map_err(|e| bad(e.to_string()))?;
            value.set_sensitive(true);
            map.insert(HeaderName::from_bytes(name.as_bytes()).map_err(|e| bad(e.to_string()))?, value);
        }
        // The headers carry keys, so a redirect is followed only on the same server.
        let same_server = reqwest::redirect::Policy::custom(|to| {
            let home = to.previous().first().map(|u| u.origin());
            if to.previous().len() < 5 && home == Some(to.url().origin()) { to.follow() } else { to.stop() }
        });
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(15))
            .redirect(same_server)
            .build()
            .map_err(|e| LinkError::Failed(e.to_string()))?;
        let wire = Wire { http, url: url.into(), headers: map, session: Mutex::new(None), version: Mutex::new(PROTOCOL.into()) };
        Ok(Self { wire: Arc::new(wire), next: AtomicU64::new(1), tools_changed: Arc::default() })
    }

    /// Uses the protocol version the server chose.
    pub fn speak(&self, version: &str) {
        *self.wire.version.lock().unwrap() = version.into();
    }

    pub async fn tell(&self, msg: &Value) -> Result<(), LinkError> {
        self.wire.post(msg).await.map(|_| ())
    }

    pub async fn ask(&self, method: &str, params: Value) -> Result<Value, LinkError> {
        let id = self.next.fetch_add(1, Ordering::SeqCst);
        // A greeting can't be cancelled.
        let mut guard = CancelOnDrop { wire: &self.wire, id, done: method == "initialize" };
        let answer = self.exchange(id, method, params).await;
        guard.done = true;
        answer
    }

    async fn exchange(&self, id: u64, method: &str, params: Value) -> Result<Value, LinkError> {
        let resp = self.wire.post(&json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params })).await?;
        let streamed = resp.headers().get("content-type").and_then(|v| v.to_str().ok()).is_some_and(|t| t.starts_with("text/event-stream"));
        let cut_off = || LinkError::Gone { why: "its answer was cut off".into(), sent: true };
        let mut body = resp.bytes_stream();
        let mut events = Events::default();
        let (mut whole, mut read) = (Vec::new(), 0);
        while let Some(piece) = body.next().await {
            let piece = piece.map_err(|_| cut_off())?;
            read += piece.len();
            if read > MOST_BYTES {
                return Err(LinkError::Failed("its answer is far too long".into()));
            }
            if !streamed {
                whole.extend_from_slice(&piece);
                continue;
            }
            for msg in events.add(&piece) {
                if msg.get("method").is_none() {
                    if msg["id"] == json!(id) {
                        return Ok(msg);
                    }
                } else if !msg["id"].is_null() {
                    let _ = self.wire.post(&answer_to(&msg)).await;
                } else if msg["method"] == "notifications/tools/list_changed" {
                    self.tools_changed.store(true, Ordering::SeqCst);
                }
            }
        }
        if streamed {
            return Err(cut_off());
        }
        serde_json::from_slice(&whole).map_err(|_| LinkError::Failed("its answer wasn't JSON; check the link".into()))
    }

    pub async fn end(&self) {
        let Some(session) = self.wire.session.lock().unwrap().take() else { return };
        let _ = self.wire.http.delete(&self.wire.url).headers(self.wire.headers.clone()).header("mcp-session-id", session).timeout(Duration::from_secs(5)).send().await;
    }
}

impl Wire {
    async fn post(&self, msg: &Value) -> Result<reqwest::Response, LinkError> {
        let session = self.session.lock().unwrap().clone();
        let version = self.version.lock().unwrap().clone();
        let mut req = self
            .http
            .post(&self.url)
            .headers(self.headers.clone())
            .header("accept", "application/json, text/event-stream")
            .header("content-type", "application/json")
            .header("mcp-protocol-version", version);
        if let Some(s) = &session {
            req = req.header("mcp-session-id", s);
        }
        let resp = req.body(msg.to_string()).send().await.map_err(|e| {
            // The error's own words can hold the link, and a link can hold a key.
            if e.is_connect() { LinkError::Failed("couldn't reach it; check the link and that it's running".into()) } else { LinkError::Gone { why: "the connection broke".into(), sent: true } }
        })?;
        if let Some(s) = resp.headers().get("mcp-session-id").and_then(|v| v.to_str().ok()) {
            *self.session.lock().unwrap() = Some(s.into());
        }
        let status = resp.status();
        match status.as_u16() {
            200..=299 => Ok(resp),
            // The server forgot the session and did nothing with the request.
            404 if session.is_some() => Err(LinkError::Gone { why: "it ended the session".into(), sent: false }),
            401 | 403 => Err(LinkError::Failed(format!("it refused the keys ({status}); check the headers"))),
            300..=399 => Err(LinkError::Failed("it sends Catbot on to another address; use that link instead".into())),
            _ => {
                let mut text = String::new();
                let mut body = resp.bytes_stream();
                while let Some(Ok(piece)) = body.next().await {
                    text.push_str(&String::from_utf8_lossy(&piece));
                    if text.len() > 800 {
                        break;
                    }
                }
                // Some servers say it this way when they forgot the session.
                if status.as_u16() == 400 && session.is_some() && text.to_lowercase().contains("session") {
                    return Err(LinkError::Gone { why: "it ended the session".into(), sent: false });
                }
                Err(LinkError::Failed(format!("it answered {status}: {}", text.chars().take(200).collect::<String>())))
            }
        }
    }
}

struct CancelOnDrop<'a> {
    wire: &'a Arc<Wire>,
    id: u64,
    done: bool,
}

impl Drop for CancelOnDrop<'_> {
    fn drop(&mut self) {
        if self.done {
            return;
        }
        if let Ok(now) = tokio::runtime::Handle::try_current() {
            let (wire, id) = (Arc::clone(self.wire), self.id);
            now.spawn(async move {
                let _ = tokio::time::timeout(Duration::from_secs(5), wire.post(&cancelled(id))).await;
            });
        }
    }
}

/// Reads server-sent events as they arrive, giving each event's JSON.
#[derive(Default)]
struct Events {
    rest: Vec<u8>,
    data: String,
}

impl Events {
    fn add(&mut self, piece: &[u8]) -> Vec<Value> {
        self.rest.extend_from_slice(piece);
        let mut found = Vec::new();
        while let Some(end) = self.rest.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = self.rest.drain(..=end).collect();
            let line = String::from_utf8_lossy(&line);
            let line = line.trim_end_matches(['\n', '\r']);
            if line.is_empty() {
                if let Ok(msg) = serde_json::from_str(&std::mem::take(&mut self.data)) {
                    found.push(msg);
                }
            } else if let Some(data) = line.strip_prefix("data:") {
                if !self.data.is_empty() {
                    self.data.push('\n');
                }
                self.data.push_str(data.strip_prefix(' ').unwrap_or(data));
            }
        }
        found
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_are_read_however_they_are_cut() {
        let text = "event: message\r\ndata: {\"id\":\r\ndata: 1}\r\n\r\n: ping\n\ndata: {\"id\":2}\n\n";
        for size in [1, 3, 200] {
            let mut events = Events::default();
            let found: Vec<Value> = text.as_bytes().chunks(size).flat_map(|c| events.add(c)).collect();
            assert_eq!(found, vec![json!({ "id": 1 }), json!({ "id": 2 })], "cut every {size}");
        }
    }
}
