//! One sign-in: the page, the browser's way back to a one-time listener on this computer, and the
//! code traded for tokens.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use base64::Engine as _;
use sha2::Digest as _;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use super::{AGENT_NAME, CONSENT, Credentials, DIRECT_SCOPE, Flow, LIFETIME, Plan, SCOPES, random_b64, token_set};

impl Plan {
    /// Starts a sign-in: listens for the browser on 127.0.0.1 and gives the page to open.
    /// `done` hears when the sign-in has ended, whichever way.
    pub async fn start(self: &std::sync::Arc<Self>, done: impl Fn() + Send + Sync + 'static) -> Result<String, String> {
        if let Some(f) = self.flow.lock().expect("flow lock").as_ref().filter(|f| f.phase == "waiting" && f.started.elapsed() < LIFETIME) {
            return Ok(f.url.clone().unwrap_or_default());
        }
        let previous = self.read()?;
        let client_id = previous.as_ref().map(|p| p.client_id.clone()).or_else(|| self.retry_client.lock().expect("retry lock").clone());
        let host_id = self.host_id()?;
        if previous.as_ref().is_some_and(|p| p.host_id != host_id) {
            return Err("This ChatGPT sign-in belongs to another computer.".into());
        }
        let listener = TcpListener::bind("127.0.0.1:0").await.map_err(|e| format!("couldn't listen for the sign-in: {e}"))?;
        let port = listener.local_addr().map_err(|e| e.to_string())?.port();
        let redirect_uri = format!("http://127.0.0.1:{port}/auth/callback");
        let (state, nonce, verifier) = (random_b64(), random_b64(), random_b64());
        let challenge = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(sha2::Sha256::digest(verifier.as_bytes()));
        let mut url = reqwest::Url::parse(&format!("{}/api/accounts/authorize", self.issuer)).map_err(|e| e.to_string())?;
        {
            let mut q = url.query_pairs_mut();
            q.append_pair("client_id", client_id.as_deref().unwrap_or("dynamic_agent_client"));
            q.append_pair("ext_agent_host_id", &host_id);
            if client_id.is_none() {
                q.append_pair("agent_name_hint", AGENT_NAME);
            }
            if let Some(email) = previous.as_ref().and_then(|p| p.email.as_deref()) {
                q.append_pair("login_hint", email);
            }
            if previous.as_ref().and_then(|p| p.tokens.as_ref()).is_some_and(|t| !t.scopes.iter().any(|s| s == DIRECT_SCOPE)) {
                q.append_pair("prompt", "consent");
            }
            q.append_pair("response_type", "code");
            q.append_pair("redirect_uri", &redirect_uri);
            q.append_pair("scope", SCOPES);
            q.append_pair("resource", &self.resource);
            q.append_pair("state", &state);
            q.append_pair("nonce", &nonce);
            q.append_pair("code_challenge_method", "S256");
            q.append_pair("code_challenge", &challenge);
        }
        let flow = Flow {
            id: uuid::Uuid::new_v4().to_string(),
            phase: "waiting",
            url: Some(url.to_string()),
            message: None,
            state,
            nonce,
            verifier,
            redirect_uri,
            previous,
            client_id,
            host_id,
            started: Instant::now(),
        };
        let flow_id = flow.id.clone();
        *self.flow.lock().expect("flow lock") = Some(flow);
        let plan = self.clone();
        let handle = tokio::spawn(async move {
            let answer = tokio::time::timeout(LIFETIME, plan.callback(listener, port)).await;
            match answer {
                Ok(Some(params)) => plan.complete(&flow_id, params).await,
                Ok(None) => plan.finish(&flow_id, "failed", Some("The sign-in didn't come back. Start again.")),
                Err(_) => plan.finish(&flow_id, "expired", Some("The ChatGPT sign-in expired. Start again.")),
            }
            done();
        });
        if let Some(prev) = self.callback_task.lock().expect("callback task lock").replace(handle) {
            prev.abort();
        }
        Ok(url.to_string())
    }

    /// Waits for the browser's one visit to /auth/callback with the right state: its query.
    async fn callback(&self, listener: TcpListener, port: u16) -> Option<HashMap<String, String>> {
        loop {
            let (mut socket, _) = listener.accept().await.ok()?;
            let mut buf = vec![0u8; 32_768];
            let mut got = 0;
            while got < buf.len() {
                let Ok(n) = tokio::time::timeout(Duration::from_secs(10), socket.read(&mut buf[got..])).await.unwrap_or(Ok(0)) else { break };
                if n == 0 {
                    break;
                }
                got += n;
                if buf[..got].windows(4).any(|w| w == b"\r\n\r\n") {
                    break;
                }
            }
            let request = String::from_utf8_lossy(&buf[..got]).to_string();
            let mut lines = request.lines();
            let first = lines.next().unwrap_or_default();
            let host_ok = lines.any(|l| l.to_ascii_lowercase().strip_prefix("host:").is_some_and(|h| h.trim() == format!("127.0.0.1:{port}")));
            let target = first.strip_prefix("GET ").and_then(|r| r.split(' ').next()).unwrap_or_default();
            let parsed = reqwest::Url::parse(&format!("http://127.0.0.1:{port}{target}")).ok();
            let mut params: HashMap<String, String> = HashMap::new();
            let mut doubled = false;
            if let Some(u) = &parsed {
                for (k, v) in u.query_pairs() {
                    doubled |= params.insert(k.into_owned(), v.into_owned()).is_some();
                }
            }
            let expected = self.flow.lock().expect("flow lock").as_ref().filter(|f| f.phase == "waiting").map(|f| f.state.clone());
            let right = host_ok
                && !doubled
                && parsed.as_ref().is_some_and(|u| u.path() == "/auth/callback")
                && expected.is_some_and(|s| params.get("state").is_some_and(|got| constant_eq(got, &s)));
            let body = if right { "Finishing the sign-in. You can go back to Catbot." } else { "This isn't the sign-in Catbot is waiting for. Go back to Catbot and try again." };
            let status = if right { "200 OK" } else { "400 Bad Request" };
            let reply = format!(
                "HTTP/1.1 {status}\r\nContent-Type: text/plain; charset=utf-8\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = socket.write_all(reply.as_bytes()).await;
            let _ = socket.shutdown().await;
            if right {
                return Some(params);
            }
        }
    }

    fn finish(&self, flow_id: &str, phase: &'static str, message: Option<&str>) {
        if let Some(f) = self.flow.lock().expect("flow lock").as_mut().filter(|f| f.id == flow_id && f.phase == "waiting") {
            f.phase = phase;
            f.url = None;
            f.message = message.map(str::to_string);
        }
    }

    pub fn cancel(&self) {
        if let Some(handle) = self.callback_task.lock().expect("callback task lock").take() {
            handle.abort();
        }
        let id = self.flow.lock().expect("flow lock").as_ref().map(|f| f.id.clone());
        if let Some(id) = id {
            self.finish(&id, "cancelled", Some("The ChatGPT sign-in was cancelled."));
        }
    }

    async fn complete(&self, flow_id: &str, params: HashMap<String, String>) {
        let outcome = self.trade(flow_id, &params).await;
        match outcome {
            Ok(allowed) => self.finish(flow_id, if allowed { "succeeded" } else { "failed" }, (!allowed).then_some(CONSENT)),
            Err(problem) => self.finish(flow_id, "failed", Some(&problem)),
        }
    }

    /// The code for tokens; the identity checked; the account kept. Whether plan use is allowed.
    async fn trade(&self, flow_id: &str, params: &HashMap<String, String>) -> Result<bool, String> {
        let flow = self.flow.lock().expect("flow lock").clone().filter(|f| f.id == flow_id).ok_or("The sign-in is gone.")?;
        if params.contains_key("error") {
            return Err("The ChatGPT sign-in wasn't approved. You can try again.".into());
        }
        let client_id = params.get("client_id").cloned().or(flow.client_id.clone()).filter(|c| !c.is_empty() && c.len() <= 256 && c != "dynamic_agent_client");
        let code = params.get("code").filter(|c| !c.is_empty() && c.len() <= 4096);
        let (Some(client_id), Some(code)) = (client_id, code) else {
            return Err("ChatGPT's answer was incomplete. Start the sign-in again.".into());
        };
        if flow.client_id.as_ref().is_some_and(|c| *c != client_id) {
            return Err("ChatGPT answered for another registration. Start again.".into());
        }
        let (status, body) = self
            .post_form(&[
                ("grant_type", "authorization_code"),
                ("client_id", &client_id),
                ("code", code),
                ("code_verifier", &flow.verifier),
                ("redirect_uri", &flow.redirect_uri),
                ("resource", &self.resource),
            ])
            .await?;
        if !status.is_success() {
            if flow.previous.is_none() && body["error"] == "invalid_grant" {
                *self.retry_client.lock().expect("retry lock") = Some(client_id.clone());
            }
            return Err("ChatGPT couldn't finish this sign-in. Start again.".into());
        }
        let tokens = token_set(&body, None)?;
        let (subject, email) = self.verify_identity(&tokens.id, &client_id, Some(&flow.nonce)).await?;
        if flow.previous.as_ref().is_some_and(|p| p.subject != subject) {
            return Err("ChatGPT signed in another account. The saved one was kept.".into());
        }
        if self.read()? != flow.previous {
            return Err("The ChatGPT sign-in changed while this one ran. Start again.".into());
        }
        let allowed = tokens.scopes.iter().any(|s| s == DIRECT_SCOPE);
        self.save(&Credentials { client_id, subject, email, host_id: flow.host_id, tokens: Some(tokens) })?;
        *self.retry_client.lock().expect("retry lock") = None;
        Ok(allowed)
    }
}

/// Compares two secrets without stopping at the first difference.
fn constant_eq(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}
