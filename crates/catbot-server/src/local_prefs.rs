//! Local model performance preferences (`<home_dir>/local-models-prefs.json`).
//!
//! Defaults favor snappy local replies without lowering the KV cache:
//! - `keep_alive = "30m"` (keeps models warm in VRAM between turns)
//! - `prewarm_on_select = true` (quietly warms an Ollama model when you open its bot)
//! - `default_think_off = true` (skips hidden reasoning tokens unless a bot sets Thinking)
//! - `service_flash_attention = true` & `service_keep_alive = true` for the optional Ollama drop-in

use std::path::Path;

use serde::{Deserialize, Serialize};

const FILE_NAME: &str = "local-models-prefs.json";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct LocalModelPrefs {
    pub keep_alive: String,
    pub prewarm_on_select: bool,
    pub default_think_off: bool,
    pub service_flash_attention: bool,
    pub service_keep_alive: bool,
    /// Bot IDs whose Ollama turns route through Catbot PitCrew (fast front-desk + Team-of-Experts).
    #[serde(alias = "chauffeur_bots")]
    pub pitcrew_bots: Vec<String>,
    /// Loopback URL for the Catbot PitCrew companion module.
    #[serde(alias = "chauffeur_endpoint")]
    pub pitcrew_endpoint: String,
}

impl Default for LocalModelPrefs {
    fn default() -> Self {
        Self {
            keep_alive: "30m".into(),
            prewarm_on_select: true,
            default_think_off: true,
            service_flash_attention: true,
            service_keep_alive: true,
            pitcrew_bots: Vec::new(),
            pitcrew_endpoint: "http://127.0.0.1:8802".into(),
        }
    }
}

impl LocalModelPrefs {
    pub fn load(home_dir: &Path) -> Self {
        let path = home_dir.join(FILE_NAME);
        std::fs::read_to_string(path)
            .ok()
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, home_dir: &Path) -> Result<(), String> {
        std::fs::create_dir_all(home_dir).map_err(|e| e.to_string())?;
        let bytes = serde_json::to_vec_pretty(self).map_err(|e| e.to_string())?;
        std::fs::write(home_dir.join(FILE_NAME), bytes).map_err(|e| e.to_string())
    }

    pub fn is_pitcrew(&self, bot_id: &str) -> bool {
        self.pitcrew_bots.iter().any(|b| b == bot_id)
    }

    pub fn set_pitcrew(&mut self, bot_id: &str, enabled: bool) {
        self.pitcrew_bots.retain(|b| b != bot_id);
        if enabled && !bot_id.trim().is_empty() {
            self.pitcrew_bots.push(bot_id.to_string());
        }
    }

    pub fn keep_alive_minutes(&self) -> Option<u32> {
        let s = self.keep_alive.trim();
        if s == "-1" || s.eq_ignore_ascii_case("never") {
            return Some(u32::MAX);
        }
        if let Some(num) = s.strip_suffix('m') {
            return num.parse::<u32>().ok().filter(|n| *n > 0);
        }
        if let Some(num) = s.strip_suffix('h') {
            return num.parse::<u32>().ok().map(|h| h.saturating_mul(60)).filter(|n| *n > 0);
        }
        s.parse::<u32>().ok().filter(|n| *n > 0)
    }

    pub fn to_patience(&self) -> engine_hub::Patience {
        engine_hub::Patience {
            keep_alive_minutes: self.keep_alive_minutes(),
            default_think_off: self.default_think_off,
            ..engine_hub::Patience::default()
        }
    }

    /// Generates the safe systemd drop-in contents (never lowers KV cache precision).
    pub fn systemd_override_text(&self) -> String {
        let mut lines = vec!["[Service]".to_string()];
        if self.service_flash_attention {
            lines.push("Environment=\"OLLAMA_FLASH_ATTENTION=1\"".into());
        }
        if self.service_keep_alive {
            let ka = match self.keep_alive.trim() {
                "-1" | "never" => "-1",
                other if !other.is_empty() => other,
                _ => "30m",
            };
            lines.push(format!("Environment=\"OLLAMA_KEEP_ALIVE={ka}\""));
        }
        lines.push(String::new());
        lines.join("\n")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_and_override_text_preserve_full_kv_cache() {
        let p = LocalModelPrefs::default();
        assert_eq!(p.keep_alive, "30m");
        assert!(p.prewarm_on_select);
        assert!(p.default_think_off);
        assert_eq!(p.keep_alive_minutes(), Some(30));
        let unit = p.systemd_override_text();
        assert!(unit.contains("OLLAMA_FLASH_ATTENTION=1"));
        assert!(unit.contains("OLLAMA_KEEP_ALIVE=30m"));
        assert!(!unit.contains("KV_CACHE"));
    }
}
