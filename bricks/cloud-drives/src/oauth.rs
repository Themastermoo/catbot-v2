//! Loopback OAuth2 PKCE flow and automatic token refresh for Google Drive and OneDrive.
//!
//! Tokens and client secrets are stored strictly in `KeyStorePort` (`<home_dir>/secrets/connections.json`),
//! never in SQLite plaintext.

use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use chrono::{DateTime, Utc};
use keys_port::KeyStorePort;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use uuid::Uuid;

use crate::store::{CloudAccount, CloudDriveError, CloudProvider};

const GOOGLE_AUTH_URL: &str = "https://accounts.google.com/o/oauth2/v2/auth";
const GOOGLE_TOKEN_URL: &str = "https://oauth2.googleapis.com/token";
const GOOGLE_SCOPES_READ: &str =
    "https://www.googleapis.com/auth/drive.readonly https://www.googleapis.com/auth/userinfo.email";
const GOOGLE_SCOPES_WRITE: &str =
    "https://www.googleapis.com/auth/drive https://www.googleapis.com/auth/userinfo.email";

const MS_AUTH_BASE: &str = "https://login.microsoftonline.com";
const MS_SCOPES_READ: &str = "offline_access User.Read Files.Read";
const MS_SCOPES_WRITE: &str = "offline_access User.Read Files.ReadWrite";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OAuthTokens {
    pub access_token: String,
    pub refresh_token: Option<String>,
    pub expires_at: Option<DateTime<Utc>>,
}

pub fn token_key(account_id: Uuid) -> String {
    format!("cloud-drives/{account_id}/tokens")
}

pub fn secret_key(account_id: Uuid) -> String {
    format!("cloud-drives/{account_id}/client_secret")
}

pub fn has_tokens(keys: &dyn KeyStorePort, account_id: Uuid) -> bool {
    keys.get(&token_key(account_id))
        .ok()
        .flatten()
        .is_some_and(|raw| !raw.trim().is_empty())
}

pub fn load_tokens(keys: &dyn KeyStorePort, account_id: Uuid) -> Option<OAuthTokens> {
    let raw = keys.get(&token_key(account_id)).ok().flatten()?;
    serde_json::from_str(&raw).ok()
}

pub fn save_tokens(
    keys: &dyn KeyStorePort,
    account_id: Uuid,
    tokens: &OAuthTokens,
) -> Result<(), CloudDriveError> {
    let raw = serde_json::to_string(tokens)
        .map_err(|e| CloudDriveError::Provider(format!("serialize token: {e}")))?;
    keys.set(&token_key(account_id), &raw)
        .map_err(CloudDriveError::Auth)
}

pub fn clear_secrets(keys: &dyn KeyStorePort, account_id: Uuid) {
    let _ = keys.remove(&token_key(account_id));
    let _ = keys.remove(&secret_key(account_id));
}

fn generate_pkce() -> (String, String) {
    let verifier = format!(
        "{}{}{}",
        Uuid::new_v4().simple(),
        Uuid::new_v4().simple(),
        Uuid::new_v4().simple()
    );
    let digest = Sha256::digest(verifier.as_bytes());
    let challenge = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(digest);
    (verifier, challenge)
}

fn url_encode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (b as char).to_string()
            }
            other => format!("%{other:02X}"),
        })
        .collect()
}

/// Starts a loopback OAuth2 PKCE flow and returns the `authorize_url` to open in the user's browser.
/// Spawns a background task waiting up to 3 minutes for the loopback callback, then exchanges the
/// code for tokens and invokes `on_complete`.
pub async fn start_pkce_flow<F>(
    account: CloudAccount,
    keys: Arc<dyn KeyStorePort>,
    http: reqwest::Client,
    on_complete: F,
) -> Result<String, CloudDriveError>
where
    F: FnOnce(Result<Option<String>, String>) + Send + 'static,
{
    if account.provider == CloudProvider::ProtonDrive {
        return Err(CloudDriveError::InvalidConfig(
            "Proton Drive uses end-to-end encryption without a public OAuth API. Connect Proton Drive using `rclone` or its local sync folder.".into(),
        ));
    }

    let client_id = account
        .config
        .client_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            CloudDriveError::InvalidConfig(
                "Enter your OAuth Client ID first (or use Sync Folder / rclone mode).".into(),
            )
        })?
        .to_string();

    let client_secret = keys
        .get(&secret_key(account.account_id))
        .ok()
        .flatten()
        .filter(|s| !s.trim().is_empty());

    let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
    let port = listener.local_addr()?.port();
    let redirect_uri = format!("http://127.0.0.1:{port}/callback");
    let (verifier, challenge) = generate_pkce();
    let state_token = Uuid::new_v4().simple().to_string();
    let writable = matches!(account.access_mode, crate::store::AccessMode::Write);

    let (auth_url, token_url) = match account.provider {
        CloudProvider::GoogleDrive => {
            let scope = if writable {
                GOOGLE_SCOPES_WRITE
            } else {
                GOOGLE_SCOPES_READ
            };
            let url = format!(
                "{GOOGLE_AUTH_URL}?client_id={}&redirect_uri={}&response_type=code&scope={}&access_type=offline&prompt=consent&code_challenge={}&code_challenge_method=S256&state={}",
                url_encode(&client_id),
                url_encode(&redirect_uri),
                url_encode(scope),
                url_encode(&challenge),
                url_encode(&state_token),
            );
            (url, GOOGLE_TOKEN_URL.to_string())
        }
        CloudProvider::OneDrive => {
            let tenant = account
                .config
                .tenant_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("common");
            let scope = if writable {
                MS_SCOPES_WRITE
            } else {
                MS_SCOPES_READ
            };
            let url = format!(
                "{MS_AUTH_BASE}/{tenant}/oauth2/v2.0/authorize?client_id={}&redirect_uri={}&response_type=code&scope={}&response_mode=query&code_challenge={}&code_challenge_method=S256&state={}",
                url_encode(&client_id),
                url_encode(&redirect_uri),
                url_encode(scope),
                url_encode(&challenge),
                url_encode(&state_token),
            );
            (url, format!("{MS_AUTH_BASE}/{tenant}/oauth2/v2.0/token"))
        }
        CloudProvider::ProtonDrive => unreachable!(),
    };

    tokio::spawn(async move {
        let outcome = await_callback_and_exchange(
            listener,
            &state_token,
            &token_url,
            &client_id,
            client_secret.as_deref(),
            &redirect_uri,
            &verifier,
            &account,
            keys.as_ref(),
            &http,
        )
        .await;
        on_complete(outcome);
    });

    Ok(auth_url)
}

#[allow(clippy::too_many_arguments)]
async fn await_callback_and_exchange(
    listener: TcpListener,
    expected_state: &str,
    token_url: &str,
    client_id: &str,
    client_secret: Option<&str>,
    redirect_uri: &str,
    verifier: &str,
    account: &CloudAccount,
    keys: &dyn KeyStorePort,
    http: &reqwest::Client,
) -> Result<Option<String>, String> {
    let accept = tokio::time::timeout(Duration::from_secs(180), listener.accept())
        .await
        .map_err(|_| "Sign-in timed out after 3 minutes.".to_string())?
        .map_err(|e| format!("callback listener error: {e}"))?;
    let (mut stream, _) = accept;

    let mut buf = vec![0u8; 8192];
    let n = stream
        .read(&mut buf)
        .await
        .map_err(|e| format!("callback read error: {e}"))?;
    let req_str = String::from_utf8_lossy(&buf[..n]);
    let first_line = req_str.lines().next().unwrap_or("");
    let path_and_query = first_line.split_whitespace().nth(1).unwrap_or("/");
    let query = path_and_query.split_once('?').map(|(_, q)| q).unwrap_or("");

    let mut code = None;
    let mut state = None;
    let mut err_param = None;
    for pair in query.split('&') {
        if let Some((k, v)) = pair.split_once('=') {
            let decoded = url_decode(v);
            match k {
                "code" => code = Some(decoded),
                "state" => state = Some(decoded),
                "error" | "error_description" => err_param = Some(decoded),
                _ => {}
            }
        }
    }

    let reply_html = |ok: bool, msg: &str| {
        let color = if ok { "#2dd4bf" } else { "#f87171" };
        let body = format!(
            "<!doctype html><html><body style=\"background:#0b1120;color:#e2e8f0;font-family:sans-serif;display:flex;align-items:center;justify-content:center;height:100vh;margin:0\"><div style=\"border:1px solid {color};border-radius:12px;padding:24px 32px;max-width:440px;text-align:center\"><h2 style=\"color:{color};margin-top:0\">Catbot V2 Cloud Drives</h2><p>{msg}</p><p style=\"opacity:.7;font-size:13px\">You can close this tab now.</p></div></body></html>"
        );
        format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
    };

    if let Some(e) = err_param {
        let _ = stream
            .write_all(reply_html(false, &format!("Sign-in failed: {e}")).as_bytes())
            .await;
        return Err(format!("OAuth provider returned error: {e}"));
    }
    if state.as_deref() != Some(expected_state) {
        let _ = stream
            .write_all(reply_html(false, "State check failed. Please try again.").as_bytes())
            .await;
        return Err("OAuth state mismatch.".into());
    }
    let Some(code) = code else {
        let _ = stream
            .write_all(reply_html(false, "No authorization code received.").as_bytes())
            .await;
        return Err("OAuth callback missing code.".into());
    };

    let mut form: Vec<(&str, String)> = vec![
        ("grant_type", "authorization_code".into()),
        ("code", code),
        ("client_id", client_id.into()),
        ("redirect_uri", redirect_uri.into()),
        ("code_verifier", verifier.into()),
    ];
    if let Some(sec) = client_secret {
        form.push(("client_secret", sec.into()));
    }

    let resp = http
        .post(token_url)
        .form(&form)
        .send()
        .await
        .map_err(|e| format!("token exchange failed: {e}"))?;
    let status = resp.status();
    let body: serde_json::Value = resp
        .json()
        .await
        .map_err(|e| format!("invalid token JSON: {e}"))?;
    if !status.is_success() {
        let msg = body["error_description"]
            .as_str()
            .or_else(|| body["error"].as_str())
            .unwrap_or("token exchange rejected");
        let _ = stream
            .write_all(reply_html(false, &format!("Sign-in error: {msg}")).as_bytes())
            .await;
        return Err(msg.to_string());
    }

    let access_token = body["access_token"]
        .as_str()
        .ok_or("token response missing access_token")?
        .to_string();
    let refresh_token = body["refresh_token"].as_str().map(str::to_string);
    let expires_in = body["expires_in"].as_i64().unwrap_or(3600);
    let tokens = OAuthTokens {
        access_token: access_token.clone(),
        refresh_token,
        expires_at: Some(Utc::now() + chrono::Duration::seconds(expires_in.saturating_sub(60))),
    };
    save_tokens(keys, account.account_id, &tokens).map_err(|e| e.to_string())?;

    let email = fetch_user_email(account.provider, &access_token, http).await;
    let _ = stream
        .write_all(
            reply_html(
                true,
                &format!(
                    "Connected {} to Catbot V2!",
                    account.provider.display_name()
                ),
            )
            .as_bytes(),
        )
        .await;
    Ok(email)
}

async fn fetch_user_email(
    provider: CloudProvider,
    access_token: &str,
    http: &reqwest::Client,
) -> Option<String> {
    let url = match provider {
        CloudProvider::GoogleDrive => "https://www.googleapis.com/oauth2/v2/userinfo",
        CloudProvider::OneDrive => "https://graph.microsoft.com/v1.0/me",
        CloudProvider::ProtonDrive => return None,
    };
    let resp = http.get(url).bearer_auth(access_token).send().await.ok()?;
    let val: serde_json::Value = resp.json().await.ok()?;
    val["email"]
        .as_str()
        .or_else(|| val["mail"].as_str())
        .or_else(|| val["userPrincipalName"].as_str())
        .map(str::to_string)
}

/// Returns a valid OAuth access token for `account`, refreshing automatically if expired.
pub async fn valid_access_token(
    account: &CloudAccount,
    keys: &dyn KeyStorePort,
    http: &reqwest::Client,
) -> Result<String, CloudDriveError> {
    let mut tokens = load_tokens(keys, account.account_id).ok_or_else(|| {
        CloudDriveError::Auth(format!(
            "{} is not signed in yet. Click Sign In in the Cloud Drives card.",
            account.label
        ))
    })?;

    let expired = tokens
        .expires_at
        .is_some_and(|exp| Utc::now() >= exp);
    if !expired {
        return Ok(tokens.access_token);
    }

    let refresh = tokens.refresh_token.clone().ok_or_else(|| {
        CloudDriveError::Auth(format!(
            "{} session expired and has no refresh token. Click Sign In again.",
            account.label
        ))
    })?;
    let client_id = account
        .config
        .client_id
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| CloudDriveError::Auth("Missing OAuth client_id for refresh.".into()))?;
    let client_secret = keys
        .get(&secret_key(account.account_id))
        .ok()
        .flatten()
        .filter(|s| !s.trim().is_empty());

    let token_url = match account.provider {
        CloudProvider::GoogleDrive => GOOGLE_TOKEN_URL.to_string(),
        CloudProvider::OneDrive => {
            let tenant = account
                .config
                .tenant_id
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or("common");
            format!("{MS_AUTH_BASE}/{tenant}/oauth2/v2.0/token")
        }
        CloudProvider::ProtonDrive => {
            return Err(CloudDriveError::Auth("Proton Drive does not use OAuth.".into()));
        }
    };

    let mut form: Vec<(&str, String)> = vec![
        ("grant_type", "refresh_token".into()),
        ("refresh_token", refresh),
        ("client_id", client_id.into()),
    ];
    if let Some(sec) = client_secret {
        form.push(("client_secret", sec));
    }

    let resp = http
        .post(&token_url)
        .form(&form)
        .send()
        .await
        .map_err(|e| CloudDriveError::Auth(format!("token refresh failed: {e}")))?;
    if !resp.status().is_success() {
        return Err(CloudDriveError::Auth(format!(
            "Token refresh failed (HTTP {}). Click Sign In again.",
            resp.status()
        )));
    }
    let val: serde_json::Value = resp
        .json()
        .await
        .map_err(|e| CloudDriveError::Auth(format!("bad refresh response: {e}")))?;
    let access = val["access_token"]
        .as_str()
        .ok_or_else(|| CloudDriveError::Auth("refresh response missing access_token".into()))?
        .to_string();
    tokens.access_token = access.clone();
    if let Some(new_ref) = val["refresh_token"].as_str() {
        tokens.refresh_token = Some(new_ref.to_string());
    }
    let expires_in = val["expires_in"].as_i64().unwrap_or(3600);
    tokens.expires_at = Some(Utc::now() + chrono::Duration::seconds(expires_in.saturating_sub(60)));
    save_tokens(keys, account.account_id, &tokens)?;
    Ok(access)
}

fn url_decode(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'+' {
            out.push(b' ');
            i += 1;
        } else if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Ok(hex) = u8::from_str_radix(
                std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or(""),
                16,
            )
        {
            out.push(hex);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}
