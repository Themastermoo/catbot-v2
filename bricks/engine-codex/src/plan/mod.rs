//! "Continue with ChatGPT": a ChatGPT plan used by Catbot's own bots.
//!
//! Catbot registers itself with OpenAI as an agent ("catbot — An agent you connected to
//! ChatGPT" in ChatGPT's settings) through OAuth with PKCE at `auth.openai.com`: the first
//! sign-in asks for the `dynamic_agent_client` and OpenAI hands back this computer's own client
//! id, kept for the next sign-ins. The browser comes back to a one-time listener on 127.0.0.1;
//! the code is traded for tokens, the identity token checked against OpenAI's keys, and the
//! tokens kept in a file only this user can read. A bot on "ChatGPT plan" runs on Codex with
//! the access token, renewed before each turn.
//!
//! Nothing here reaches the interface but the sign-in page's address and safe status.

mod flow;
mod identity;

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::CodexModel;

const ISSUER: &str = "https://auth.openai.com";
const RESOURCE: &str = "https://api.openai.com/v1";
/// The scope that lets an agent use the person's plan.
pub const DIRECT_SCOPE: &str = "chatgpt.tokens.use.direct";
const SCOPES: &str = "openid profile email offline_access resource.invoke chatgpt.tokens.use.direct";
/// The name ChatGPT shows for Catbot in its list of connected agents.
const AGENT_NAME: &str = "catbot";
/// How long a sign-in waits for the browser.
const LIFETIME: Duration = Duration::from_secs(15 * 60);
pub const SIGN_IN: &str = "Continue with ChatGPT in Settings › AI to use your ChatGPT plan.";
pub const CONSENT: &str = "ChatGPT plan usage isn't allowed yet. Continue with ChatGPT again and allow it.";

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
struct Tokens {
    access: String,
    refresh: String,
    id: String,
    scopes: Vec<String>,
    /// Unix milliseconds.
    expires_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    earliest_refresh_at: Option<i64>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
struct Credentials {
    client_id: String,
    subject: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    email: Option<String>,
    host_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    tokens: Option<Tokens>,
}

/// A sign-in under way, or how the last one ended.
#[derive(Clone, Debug)]
struct Flow {
    id: String,
    /// "waiting", "succeeded", "failed", "expired", "cancelled".
    phase: &'static str,
    url: Option<String>,
    message: Option<String>,
    state: String,
    nonce: String,
    verifier: String,
    redirect_uri: String,
    previous: Option<Credentials>,
    client_id: Option<String>,
    host_id: String,
    started: Instant,
}

/// The ChatGPT plan's sign-in and tokens, for this computer.
pub struct Plan {
    dir: PathBuf,
    issuer: String,
    resource: String,
    flow: Mutex<Option<Flow>>,
    /// The active loopback callback listener task, aborted on cancel or restart.
    callback_task: Mutex<Option<tokio::task::JoinHandle<()>>>,
    /// Cached OpenAI JWKS keys (TTL 1 hour, bypassed on key rotation).
    jwks: tokio::sync::Mutex<Option<(Instant, jsonwebtoken::jwk::JwkSet)>>,
    /// A client OpenAI made for a sign-in that didn't finish: used again, not a new one each try.
    retry_client: Mutex<Option<String>>,
    /// One renewal at a time: a refresh token is used once.
    renewing: tokio::sync::Mutex<()>,
}

fn client() -> &'static reqwest::Client {
    static CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    CLIENT.get_or_init(|| reqwest::Client::builder().connect_timeout(Duration::from_secs(10)).build().unwrap_or_default())
}

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

fn random_b64() -> String {
    let mut bytes = Vec::with_capacity(32);
    bytes.extend_from_slice(uuid::Uuid::new_v4().as_bytes());
    bytes.extend_from_slice(uuid::Uuid::new_v4().as_bytes());
    {
        use base64::Engine as _;
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
    }
}

fn private_dir(path: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

fn write_private(path: &Path, text: &str) -> std::io::Result<()> {
    let tmp = path.with_extension("tmp");
    {
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        use std::io::Write;
        let mut file = options.open(&tmp)?;
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
    }
    std::fs::rename(tmp, path)
}

impl Plan {
    /// `dir`: a private folder of Catbot's for this account.
    pub fn new(dir: PathBuf) -> Self {
        Self::with(dir, ISSUER.into(), RESOURCE.into())
    }

    /// With a stand-in on this computer for OpenAI, for tests.
    pub fn at(dir: PathBuf, loopback: &str) -> Self {
        let base = loopback.trim_end_matches('/');
        assert!(base.starts_with("http://127.0.0.1:"), "a stand-in is on this computer");
        Self::with(dir, base.into(), format!("{base}/v1"))
    }

    fn with(dir: PathBuf, issuer: String, resource: String) -> Self {
        Plan {
            dir,
            issuer,
            resource,
            flow: Mutex::new(None),
            callback_task: Mutex::new(None),
            jwks: tokio::sync::Mutex::new(None),
            retry_client: Mutex::new(None),
            renewing: tokio::sync::Mutex::new(()),
        }
    }

    /// The API address bots use with the token.
    pub fn resource(&self) -> &str {
        &self.resource
    }

    fn read(&self) -> Result<Option<Credentials>, String> {
        match std::fs::read_to_string(self.dir.join("credentials.json")) {
            Ok(text) => serde_json::from_str(&text).map(Some).map_err(|_| "The saved ChatGPT sign-in can't be read. Continue with ChatGPT again.".to_string()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(_) => Err("The saved ChatGPT sign-in can't be read safely.".into()),
        }
    }

    fn save(&self, record: &Credentials) -> Result<(), String> {
        private_dir(&self.dir).map_err(|e| e.to_string())?;
        write_private(&self.dir.join("credentials.json"), &serde_json::to_string(record).map_err(|e| e.to_string())?).map_err(|e| e.to_string())
    }

    /// This computer's own id with OpenAI, kept beside the account folder.
    fn host_id(&self) -> Result<String, String> {
        let parent = self.dir.parent().unwrap_or(&self.dir).to_path_buf();
        private_dir(&parent).map_err(|e| e.to_string())?;
        let path = parent.join("host-id.json");
        if let Ok(text) = std::fs::read_to_string(&path) {
            let value: Value = serde_json::from_str(&text).map_err(|_| "The saved ChatGPT host id is invalid.")?;
            return value["hostId"].as_str().filter(|h| h.starts_with("urn:uuid:")).map(str::to_string).ok_or("The saved ChatGPT host id is invalid.".into());
        }
        let id = format!("urn:uuid:{}", uuid::Uuid::new_v4());
        write_private(&path, &json!({ "hostId": id }).to_string()).map_err(|e| e.to_string())?;
        Ok(id)
    }

    /// What the interface may know: signed in or not, as whom, why not, and a sign-in under way.
    pub fn snapshot(&self) -> Value {
        let record = self.read();
        let flow = self.flow.lock().expect("flow lock").clone();
        let sign_in = flow.map(|f| json!({ "id": f.id, "phase": f.phase, "url": f.url, "message": f.message }));
        match record {
            Ok(Some(r)) => {
                let allowed = r.tokens.as_ref().is_some_and(|t| t.scopes.iter().any(|s| s == DIRECT_SCOPE));
                json!({
                    "signedIn": allowed,
                    "email": r.email,
                    "reason": if r.tokens.is_none() { Some(SIGN_IN) } else if !allowed { Some(CONSENT) } else { None },
                    "signIn": sign_in,
                })
            }
            Ok(None) => json!({ "signedIn": false, "reason": SIGN_IN, "signIn": sign_in }),
            Err(problem) => json!({ "signedIn": false, "reason": problem, "signIn": sign_in }),
        }
    }

    pub fn signed_in(&self) -> bool {
        self.snapshot()["signedIn"] == true
    }

    async fn post_form(&self, form: &[(&str, &str)]) -> Result<(reqwest::StatusCode, Value), String> {
        static NO_REDIRECT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
        let client = NO_REDIRECT.get_or_init(|| {
            reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .connect_timeout(Duration::from_secs(10))
                .pool_max_idle_per_host(4)
                .build()
                .unwrap_or_else(|_| reqwest::Client::new())
        });
        let answer = client
            .post(format!("{}/api/accounts/oauth/token", self.issuer))
            .timeout(Duration::from_secs(15))
            .form(form)
            .send()
            .await
            .map_err(|_| "Couldn't reach ChatGPT. Check the connection and try again.".to_string())?;
        let status = answer.status();
        let bytes = answer.bytes().await.map_err(|e| e.to_string())?;
        if bytes.len() > 1_048_576 {
            return Err("ChatGPT's answer was too big.".into());
        }
        Ok((status, serde_json::from_slice(&bytes).unwrap_or(Value::Null)))
    }

    /// A token for a turn, renewed when it's near its end.
    pub async fn access_token(&self) -> Result<String, String> {
        let _one = self.renewing.lock().await;
        let mut record = self.read()?.ok_or(SIGN_IN)?;
        let tokens = record.tokens.clone().ok_or(SIGN_IN)?;
        if !tokens.scopes.iter().any(|s| s == DIRECT_SCOPE) {
            return Err(CONSENT.into());
        }
        if tokens.expires_at > now_ms() + 120_000 {
            return Ok(tokens.access);
        }
        if tokens.earliest_refresh_at.is_some_and(|at| at > now_ms()) {
            return if tokens.expires_at > now_ms() { Ok(tokens.access) } else { Err("ChatGPT's sign-in can't renew yet. Try again shortly.".into()) };
        }
        let (status, body) = self.post_form(&[("grant_type", "refresh_token"), ("client_id", &record.client_id), ("refresh_token", &tokens.refresh), ("resource", &self.resource)]).await?;
        if !status.is_success() {
            let code = body["error"].as_str().or(body["error"]["code"].as_str()).unwrap_or_default();
            if ["invalid_grant", "invalid_refresh_token", "token_expired", "refresh_token_expired", "refresh_token_invalidated", "refresh_token_reused"].contains(&code) {
                record.tokens = None;
                self.save(&record)?;
                return Err(SIGN_IN.into());
            }
            return Err("ChatGPT couldn't renew the sign-in right now. Try again later; it's still saved.".into());
        }
        // The old refresh token is spent: anything wrong with the new ones means signing in again.
        let renewed = match token_set(&body, Some(&tokens)) {
            Ok(t) => {
                if body["id_token"].is_string() {
                    match self.verify_identity(&t.id, &record.client_id, None).await {
                        Ok((subject, _)) if subject == record.subject => Ok(t),
                        Ok(_) => Err("ChatGPT renewed another account.".to_string()),
                        Err(e) => Err(e),
                    }
                } else {
                    Ok(t)
                }
            }
            Err(e) => Err(e),
        };
        match renewed {
            Ok(t) => {
                let access = t.access.clone();
                let allowed = t.scopes.iter().any(|s| s == DIRECT_SCOPE);
                record.tokens = Some(t);
                self.save(&record)?;
                if allowed { Ok(access) } else { Err(CONSENT.into()) }
            }
            Err(_) => {
                record.tokens = None;
                self.save(&record)?;
                Err("ChatGPT's renewal couldn't be checked. Continue with ChatGPT again.".into())
            }
        }
    }

    /// The models the plan offers: with their thinking levels.
    pub async fn models(&self) -> Result<Vec<CodexModel>, String> {
        let token = self.access_token().await?;
        let answer = client()
            .get(format!("{}/models", self.resource))
            .bearer_auth(token)
            .timeout(Duration::from_secs(15))
            .send()
            .await
            .map_err(|_| "ChatGPT's models are out of reach right now.".to_string())?;
        if !answer.status().is_success() {
            return Err(format!("ChatGPT didn't list its models ({}).", answer.status()));
        }
        let body: Value = answer.json().await.map_err(|_| "ChatGPT's model list can't be read.".to_string())?;
        let mut out: Vec<CodexModel> = Vec::new();
        for m in body["models"].as_array().into_iter().flatten() {
            let (Some(slug), Some(name)) = (m["slug"].as_str(), m["display_name"].as_str()) else { continue };
            if m["visibility"] != "list" || slug.is_empty() || slug.len() > 256 || slug.chars().any(|c| c.is_whitespace() || c.is_control()) {
                continue;
            }
            if !out.iter().any(|o| o.id == slug) {
                // The plan goes through Codex: the levels every one of its models takes.
                out.push(CodexModel { id: slug.into(), label: name.into(), efforts: ["low", "medium", "high"].map(String::from).to_vec(), default: false });
            }
        }
        Ok(out)
    }

    /// Signs out here, and asks OpenAI to end the sign-in too. Whether OpenAI confirmed it.
    pub async fn sign_out(&self) -> Result<bool, String> {
        self.cancel();
        let _one = self.renewing.lock().await;
        let Some(mut record) = self.read()? else { return Ok(true) };
        let Some(tokens) = record.tokens.take() else { return Ok(true) };
        let mut revoked = tokens.refresh.is_empty();
        if !revoked {
            let client = client();
            let discovery: Option<Value> = async { client.get(format!("{}/.well-known/openid-configuration", self.issuer)).timeout(Duration::from_secs(15)).send().await.ok()?.json().await.ok() }.await;
            let endpoint = discovery
                .as_ref()
                .filter(|d| d["issuer"] == self.issuer.as_str())
                .and_then(|d| d["revocation_endpoint"].as_str())
                .filter(|e| e.starts_with(&format!("{}/", self.issuer)))
                .map(str::to_string);
            if let Some(endpoint) = endpoint {
                let form = [("token", tokens.refresh.as_str()), ("token_type_hint", "refresh_token"), ("client_id", record.client_id.as_str())];
                revoked = client.post(endpoint).form(&form).timeout(Duration::from_secs(15)).send().await.is_ok_and(|r| r.status().as_u16() == 200);
            }
        }
        self.save(&record)?;
        Ok(revoked)
    }
}

/// Tokens from a token answer (keeping the old identity token and scopes when a renewal leaves
/// them out).
fn token_set(body: &Value, previous: Option<&Tokens>) -> Result<Tokens, String> {
    let incomplete = || "ChatGPT gave incomplete credentials. Continue with ChatGPT again.".to_string();
    let access = body["access_token"].as_str().filter(|a| !a.is_empty()).ok_or_else(incomplete)?;
    if !body["token_type"].as_str().is_some_and(|t| t.eq_ignore_ascii_case("bearer")) {
        return Err(incomplete());
    }
    let expires_in = body["expires_in"].as_f64().filter(|e| *e > 0.0 && *e <= 86_400.0).ok_or_else(incomplete)?;
    let id = body["id_token"].as_str().map(str::to_string).or_else(|| previous.map(|p| p.id.clone())).ok_or_else(incomplete)?;
    let scopes: Vec<String> = match body["scope"].as_str() {
        Some(s) => s.split_whitespace().map(str::to_string).collect(),
        None => previous.map(|p| p.scopes.clone()).ok_or_else(incomplete)?,
    };
    let refresh = body["refresh_token"].as_str().unwrap_or_default().to_string();
    if scopes.iter().any(|s| s == DIRECT_SCOPE) && refresh.is_empty() {
        return Err("ChatGPT gave no way to renew the plan's sign-in. Continue with ChatGPT again.".into());
    }
    Ok(Tokens {
        access: access.to_string(),
        refresh,
        id,
        scopes,
        expires_at: now_ms() + (expires_in * 1000.0) as i64,
        earliest_refresh_at: body["earliest_refresh_at"].as_f64().map(|s| (s * 1000.0) as i64),
    })
}

/// The Codex settings that point a turn at the plan: OpenAI's API with the token from
/// `CATBOT_CHATGPT_TOKEN` (which Codex keeps out of the bot's shell, as it does every *TOKEN*).
pub fn codex_args(resource: &str) -> Vec<String> {
    let quoted = serde_json::to_string(resource).unwrap_or_default();
    [
        "-c".to_string(),
        "model_provider=\"catbot_chatgpt_plan\"".to_string(),
        "-c".to_string(),
        "model_providers.catbot_chatgpt_plan.name=\"ChatGPT plan\"".to_string(),
        "-c".to_string(),
        format!("model_providers.catbot_chatgpt_plan.base_url={quoted}"),
        "-c".to_string(),
        "model_providers.catbot_chatgpt_plan.env_key=\"CATBOT_CHATGPT_TOKEN\"".to_string(),
        "-c".to_string(),
        "model_providers.catbot_chatgpt_plan.wire_api=\"responses\"".to_string(),
        "-c".to_string(),
        "model_providers.catbot_chatgpt_plan.requires_openai_auth=false".to_string(),
        "-c".to_string(),
        "model_providers.catbot_chatgpt_plan.supports_websockets=false".to_string(),
        "-c".to_string(),
        "cli_auth_credentials_store=\"ephemeral\"".to_string(),
        "-c".to_string(),
        "features.tool_search=false".to_string(),
    ]
    .to_vec()
}
