//! Pictures from an AI's image address (OpenAI's, xAI's).

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use base64::Engine as _;
use futures_util::StreamExt;
use serde_json::{Value, json};

use crate::{Drawer, Drawn};

const PATIENCE: Duration = Duration::from_secs(300);
const MOST_BYTES: usize = 40 * 1024 * 1024;

/// Where to ask, and the key.
pub struct Access {
    pub url: String,
    pub key: String,
}

pub struct ApiDrawer {
    id: &'static str,
    name: &'static str,
    model: &'static str,
    /// Asked each time, so a key saved a moment ago works.
    access: Arc<dyn Fn() -> Option<Access> + Send + Sync>,
    http: reqwest::Client,
}

impl ApiDrawer {
    pub fn openai(access: Arc<dyn Fn() -> Option<Access> + Send + Sync>, http: reqwest::Client) -> Self {
        Self { id: "openai", name: "OpenAI", model: "gpt-image-2", access, http }
    }

    pub fn xai(access: Arc<dyn Fn() -> Option<Access> + Send + Sync>, http: reqwest::Client) -> Self {
        Self { id: "xai", name: "xAI", model: "grok-imagine-image-2.0", access, http }
    }
}

/// Whether an address is on this computer or the home network: an answer from elsewhere must not
/// make Catbot fetch from there.
fn is_private(host: &str) -> bool {
    let host = host.trim_matches(['[', ']']).to_ascii_lowercase();
    if host == "localhost" || host.ends_with(".localhost") || host.ends_with(".local") {
        return true;
    }
    match host.parse::<std::net::IpAddr>() {
        Ok(std::net::IpAddr::V4(ip)) => ip.is_loopback() || ip.is_private() || ip.is_link_local() || ip.is_unspecified() || ip.is_broadcast() || ip.is_multicast(),
        Ok(std::net::IpAddr::V6(ip)) => {
            let first = ip.segments()[0];
            ip.is_loopback() || ip.is_unspecified() || ip.is_multicast() || first & 0xfe00 == 0xfc00 || first & 0xffc0 == 0xfe80 || ip.to_ipv4_mapped().is_some()
        }
        Err(_) => false,
    }
}

/// The kind of picture, from its first bytes; None when it's no picture.
pub(crate) fn kind_of(bytes: &[u8]) -> Option<&'static str> {
    match bytes {
        [0x89, b'P', b'N', b'G', ..] => Some("image/png"),
        [0xff, 0xd8, 0xff, ..] => Some("image/jpeg"),
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => Some("image/webp"),
        _ => None,
    }
}

async fn read(resp: reqwest::Response) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let mut body = resp.bytes_stream();
    while let Some(piece) = body.next().await {
        out.extend_from_slice(&piece.map_err(|_| "the answer was cut off")?);
        if out.len() > MOST_BYTES {
            return Err("the picture is too big to save".into());
        }
    }
    Ok(out)
}

#[async_trait]
impl Drawer for ApiDrawer {
    fn id(&self) -> &str {
        self.id
    }

    fn label(&self, model: Option<&str>) -> Option<String> {
        (self.access)().map(|_| format!("{} · {}", self.name, model.unwrap_or(self.model)))
    }

    async fn draw(&self, _bot_id: &str, model: Option<&str>, prompt: &str) -> Result<Drawn, String> {
        let access = (self.access)().ok_or_else(|| format!("{} has no key saved", self.name))?;
        let mut body = json!({ "model": model.unwrap_or(self.model), "prompt": prompt, "n": 1 });
        if self.id == "xai" {
            body["response_format"] = json!("b64_json");
        } else {
            body["size"] = json!("1024x1024");
        }
        let asked = self.http.post(format!("{}/images/generations", access.url)).timeout(PATIENCE).bearer_auth(&access.key).json(&body).send().await;
        let resp = asked.map_err(|_| format!("couldn't reach {}", self.name))?;
        let status = resp.status();
        let answer: Value = serde_json::from_slice(&read(resp).await?).unwrap_or_default();
        if !status.is_success() {
            let said = answer["error"]["message"].as_str().or(answer["error"].as_str()).unwrap_or("no reason given");
            // Some refusals quote the key they were given.
            return Err(format!("{} said no ({status}): {}", self.name, said.replace(&access.key, "(the key)")));
        }
        let picture = &answer["data"][0];
        let bytes = if let Some(text) = picture["b64_json"].as_str() {
            base64::engine::general_purpose::STANDARD.decode(text).map_err(|_| format!("{}'s picture didn't read", self.name))?
        } else {
            let url = picture["url"].as_str().and_then(|u| reqwest::Url::parse(u).ok()).ok_or_else(|| format!("{} sent no picture", self.name))?;
            let own = reqwest::Url::parse(&access.url).is_ok_and(|a| a.origin() == url.origin());
            if !own && (url.scheme() != "https" || url.host_str().is_none_or(is_private)) {
                return Err(format!("{} gave an address for the picture that Catbot won't fetch from", self.name));
            }
            // No redirects, for the same reason. The key doesn't go along.
            let plain = reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).build().map_err(|e| e.to_string())?;
            let resp = plain.get(url).timeout(PATIENCE).send().await.map_err(|_| "couldn't download the picture")?;
            if !resp.status().is_success() {
                return Err(format!("couldn't download the picture ({})", resp.status()));
            }
            read(resp).await?
        };
        let mime = kind_of(&bytes).ok_or_else(|| format!("{} sent something that isn't a picture", self.name))?;
        Ok(Drawn::Bytes { mime: mime.into(), bytes })
    }
}

#[cfg(test)]
mod tests {
    use super::is_private;

    #[test]
    fn home_addresses_are_private() {
        for host in ["localhost", "127.0.0.1", "192.168.1.4", "10.0.0.1", "[::1]", "[::ffff:127.0.0.1]", "fe80::1", "nas.local"] {
            assert!(is_private(host), "{host}");
        }
        assert!(!is_private("images.example.com") && !is_private("8.8.8.8"));
    }
}
