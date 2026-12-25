//! OpenRouter's log-in: OAuth with PKCE. The browser comes back to Catbot with a code, which is
//! traded for a key.

use std::sync::Mutex;
use std::time::Duration;

use base64::Engine as _;
use serde_json::{Value, json};
use sha2::Digest as _;
use uuid::Uuid;

struct Asked {
    state: String,
    verifier: String,
}

pub struct OpenRouterLogIn {
    at: String,
    asked: Mutex<Option<Asked>>,
}

impl Default for OpenRouterLogIn {
    fn default() -> Self {
        Self::at("https://openrouter.ai")
    }
}

impl OpenRouterLogIn {
    pub fn at(url: &str) -> Self {
        Self { at: url.trim_end_matches('/').into(), asked: Mutex::default() }
    }

    /// The page to open. `back` is Catbot's own address on this computer. A new one replaces the last.
    pub fn start(&self, back: &str) -> Result<String, String> {
        let verifier = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
        let challenge = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(sha2::Sha256::digest(verifier.as_bytes()));
        let state = Uuid::new_v4().simple().to_string();
        let mut page = reqwest::Url::parse(&format!("{}/auth", self.at)).map_err(|e| e.to_string())?;
        page.query_pairs_mut()
            .append_pair("callback_url", back)
            .append_pair("code_challenge", &challenge)
            .append_pair("code_challenge_method", "S256")
            .append_pair("state", &state)
            .append_pair("key_label", "Catbot");
        *self.asked.lock().unwrap_or_else(|e| e.into_inner()) = Some(Asked { state, verifier });
        Ok(page.into())
    }

    pub fn cancel(&self) {
        self.asked.lock().unwrap_or_else(|e| e.into_inner()).take();
    }

    /// The browser is back: the key, for the log-in under way only.
    pub async fn finish(&self, code: &str, state: &str) -> Result<String, String> {
        let asked = {
            let mut asked = self.asked.lock().unwrap_or_else(|e| e.into_inner());
            match asked.as_ref() {
                None => return Err("No OpenRouter log-in is under way. Start it again from Catbot.".into()),
                // Another's visit doesn't end the person's own.
                Some(a) if a.state != state => return Err("This isn't the log-in Catbot started. Try again from Catbot.".into()),
                Some(_) => asked.take().expect("checked"),
            }
        };
        if code.is_empty() || code.len() > 4096 {
            return Err("OpenRouter gave no code. Start the log-in again from Catbot.".into());
        }
        let ask = json!({ "code": code, "code_verifier": asked.verifier, "code_challenge_method": "S256" });
        let answer = reqwest::Client::new().post(format!("{}/api/v1/auth/keys", self.at)).timeout(Duration::from_secs(30)).json(&ask).send().await;
        let answer = answer.map_err(|_| "Couldn't reach OpenRouter. Try again.".to_string())?;
        let status = answer.status();
        let body: Value = answer.json().await.unwrap_or_default();
        match body["key"].as_str() {
            Some(key) if status.is_success() && !key.is_empty() => Ok(key.to_string()),
            _ => Err(format!("OpenRouter gave no key ({status}). Start the log-in again from Catbot.")),
        }
    }
}
