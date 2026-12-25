//! Whether a program Catbot downloads has a newer version, from the ACP registry's public file.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde_json::Value;

const REGISTRY: &str = "https://raw.githubusercontent.com/agentclientprotocol/registry/main";
/// Asked at most this often.
const KEEP: Duration = Duration::from_secs(12 * 3600);

pub struct Registry {
    at: String,
    seen: Mutex<HashMap<String, (Instant, String)>>,
}

impl Default for Registry {
    fn default() -> Self {
        Self::at(REGISTRY)
    }
}

impl Registry {
    pub fn at(url: &str) -> Self {
        Self { at: url.trim_end_matches('/').into(), seen: Mutex::default() }
    }

    /// The newest version the registry lists.
    pub async fn latest(&self, engine_id: &str) -> Result<String, String> {
        let entry = match engine_id {
            "antigravity" => "antigravity-acp",
            "muse-code" => "muse-code",
            _ => return Err("Catbot doesn't download this one.".into()),
        };
        if let Some((at, version)) = self.seen.lock().unwrap_or_else(|e| e.into_inner()).get(engine_id) && at.elapsed() < KEEP {
            return Ok(version.clone());
        }
        let trouble = |_| "Couldn't read the list of versions. Try again later.".to_string();
        let answer = reqwest::Client::new().get(format!("{}/{entry}/agent.json", self.at)).timeout(Duration::from_secs(10)).send().await.map_err(trouble)?;
        let listed: Value = answer.error_for_status().map_err(trouble)?.json().await.map_err(trouble)?;
        // It is shown to the person, so only what a version looks like.
        let plain = |v: &&str| v.len() <= 32 && v.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '+'));
        let version = listed["version"].as_str().filter(plain).ok_or("The list of versions has no version for it.")?.to_string();
        self.seen.lock().unwrap_or_else(|e| e.into_inner()).insert(engine_id.into(), (Instant::now(), version.clone()));
        Ok(version)
    }
}

pub fn newer(theirs: &str, ours: &str) -> bool {
    let numbers = |v: &str| -> [u32; 3] {
        let mut parts = v.trim().trim_start_matches(['v', 'V']).split(['.', '-', '+']).map(|n| n.parse().unwrap_or(0));
        std::array::from_fn(|_| parts.next().unwrap_or(0))
    };
    numbers(theirs) > numbers(ours)
}
