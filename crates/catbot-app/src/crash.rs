//! Structured scrubbed crash report writer for `catbot-app`.
//!
//! Catches panics and writes JSON crash reports to `<home_dir>/crashes/crash-<ts>.json` with
//! potential API keys / bearer tokens scrubbed so they can be shared safely.

use std::path::Path;

use chrono::Utc;
use serde_json::json;

pub fn scrub_secrets(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for token in input.split_inclusive(char::is_whitespace) {
        let trimmed = token.trim();
        let lower = trimmed.to_ascii_lowercase();
        let is_secret = trimmed.starts_with("sk-")
            || trimmed.starts_with("xai-")
            || trimmed.starts_with("AIza")
            || trimmed.starts_with("ghp_")
            || trimmed.starts_with("exp-")
            || lower.contains("api_key=")
            || lower.contains("bearer");
        if is_secret && trimmed.len() >= 12 {
            out.push_str("[REDACTED] ");
        } else {
            out.push_str(token);
        }
    }
    out
}

pub fn install_crash_hook(home_dir: &Path) {
    let crashes_dir = home_dir.join("crashes");
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = std::fs::create_dir_all(&crashes_dir);
        let now = Utc::now();
        let id = format!("crash-{}", now.format("%Y%m%d-%H%M%S"));
        let msg = scrub_secrets(&info.to_string());
        let location = info
            .location()
            .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
            .unwrap_or_else(|| "unknown".into());
        let report = json!({
            "id": id,
            "version": env!("CARGO_PKG_VERSION"),
            "os": std::env::consts::OS,
            "arch": std::env::consts::ARCH,
            "occurred_at": now.to_rfc3339(),
            "location": location,
            "message": msg,
        });
        let path = crashes_dir.join(format!("{}.json", report["id"].as_str().unwrap_or("crash")));
        if let Ok(bytes) = serde_json::to_vec_pretty(&report) {
            let _ = std::fs::write(path, bytes);
        }
        prev(info);
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scrubs_api_keys_from_panic_messages() {
        let raw = "panic near sk-1234567890abcdef and AIzaSyA1234567890 okay";
        let clean = scrub_secrets(raw);
        assert!(!clean.contains("sk-1234567890abcdef"));
        assert!(!clean.contains("AIzaSyA1234567890"));
        assert!(clean.contains("[REDACTED]"));
        assert!(clean.contains("okay"));
    }
}
