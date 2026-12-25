//! The API keys, in a file only this user can read. They never reach the database, a log, an
//! event or a page: only the last four characters do.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use crate::EngineError;

pub struct SecretKeyStore {
    path: PathBuf,
    keys: Mutex<BTreeMap<String, String>>,
}

impl std::fmt::Debug for SecretKeyStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SecretKeyStore").field("path", &self.path).finish_non_exhaustive()
    }
}

impl SecretKeyStore {
    pub fn open(home_dir: &Path) -> Self {
        let path = home_dir.join("secrets").join("api_keys.json");
        let keys = std::fs::read_to_string(&path).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
        Self { path, keys: Mutex::new(keys) }
    }

    fn keys(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, String>> {
        self.keys.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Saves a key. Gives back its last four characters.
    pub fn set_key(&self, engine_id: &str, secret: &str) -> Result<String, EngineError> {
        let secret = check(secret).map_err(|detail| EngineError::Unavailable { engine_id: engine_id.into(), detail: detail.into() })?;
        let mut keys = self.keys();
        let mut next = keys.clone();
        next.insert(engine_id.into(), secret.into());
        self.save(&next)?;
        *keys = next;
        Ok(last4(secret))
    }

    pub fn clear_key(&self, engine_id: &str) -> Result<(), EngineError> {
        let mut keys = self.keys();
        let mut next = keys.clone();
        next.remove(engine_id);
        self.save(&next)?;
        *keys = next;
        Ok(())
    }

    pub fn saved(&self, engine_id: &str) -> Option<String> {
        self.keys().get(engine_id).cloned()
    }

    /// Private from its first byte, then moved into place: a crash leaves the old file whole.
    fn save(&self, keys: &BTreeMap<String, String>) -> std::io::Result<()> {
        let dir = self.path.parent().expect("a file in a folder");
        std::fs::create_dir_all(dir)?;
        #[cfg(unix)]
        std::fs::set_permissions(dir, std::os::unix::fs::PermissionsExt::from_mode(0o700))?;
        let staged = dir.join(format!("api_keys.{}.tmp", uuid::Uuid::new_v4().simple()));
        let saved = engine_kit::write_private(&staged, &serde_json::to_vec_pretty(keys)?).and_then(|_| std::fs::rename(&staged, &self.path));
        if saved.is_err() {
            let _ = std::fs::remove_file(&staged);
        }
        saved
    }
}

/// What is plainly not a key.
fn check(key: &str) -> Result<&str, &'static str> {
    let key = key.trim();
    if key.is_empty() {
        return Err("Paste the key itself.");
    }
    if key.starts_with("http://") || key.starts_with("https://") {
        return Err("That looks like a web address. Paste the key itself.");
    }
    if key.chars().any(|c| c.is_whitespace() || c.is_control()) || key.len() > 4096 {
        return Err("That doesn't look like a key: it has spaces in it, or it is far too long.");
    }
    Ok(key)
}

pub(crate) fn last4(secret: &str) -> String {
    let chars: Vec<char> = secret.chars().collect();
    // A short one would be shown nearly whole.
    let tail: String = if chars.len() > 8 { chars[chars.len() - 4..].iter().collect() } else { String::new() };
    format!("••••{tail}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_is_kept_private_and_only_its_end_is_shown() {
        let dir = tempfile::tempdir().unwrap();
        let store = SecretKeyStore::open(dir.path());
        assert_eq!(store.set_key("openai", " sk-super-secret-9876\n").unwrap(), "••••9876");
        assert!(!format!("{store:?}").contains("secret-9876"));
        assert!(store.set_key("openai", "https://platform.openai.com/keys").is_err());
        assert!(store.set_key("openai", "two words").is_err());
        assert_eq!(SecretKeyStore::open(dir.path()).saved("openai").as_deref(), Some("sk-super-secret-9876"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(dir.path().join("secrets/api_keys.json")).unwrap().permissions().mode() & 0o777, 0o600);
        }
        store.clear_key("openai").unwrap();
        assert_eq!(SecretKeyStore::open(dir.path()).saved("openai"), None);
    }
}
