//! Contract for keeping sign-in keys at home (`keys.store/v1`).
//!
//! A brick that signs in somewhere asks this port for its key by name (`mail/work/password`). The
//! host decides where keys live: a file only the user can read, or the desktop's keychain. Values
//! never go to a bot, a log, an event or the page: a page gets [`ends`] at most.

use std::collections::BTreeMap;
use std::sync::Mutex;

pub const CONTRACT: &str = "keys.store/v1";

pub trait KeyStorePort: Send + Sync {
    /// The key, or None when there is none. `Err` means the store itself can't be read.
    fn get(&self, name: &str) -> Result<Option<String>, String>;
    fn set(&self, name: &str, value: &str) -> Result<(), String>;
    /// Removes a key; one that isn't there is no error.
    fn remove(&self, name: &str) -> Result<(), String>;
}

/// What a page may show of a key: its last four characters, or none of a short one.
pub fn ends(value: &str) -> String {
    let chars: Vec<char> = value.chars().collect();
    if chars.len() < 8 {
        return "••••".into();
    }
    format!("••••{}", chars[chars.len() - 4..].iter().collect::<String>())
}

/// Whether a value from the page is one of ours shown masked, so the saved one stays.
pub fn is_masked(value: &str) -> bool {
    value.starts_with("••••")
}

/// Keys in memory, for tests.
#[derive(Default)]
pub struct MemoryKeys(Mutex<BTreeMap<String, String>>);

impl KeyStorePort for MemoryKeys {
    fn get(&self, name: &str) -> Result<Option<String>, String> {
        Ok(self.0.lock().unwrap().get(name).cloned())
    }
    fn set(&self, name: &str, value: &str) -> Result<(), String> {
        self.0.lock().unwrap().insert(name.into(), value.into());
        Ok(())
    }
    fn remove(&self, name: &str) -> Result<(), String> {
        self.0.lock().unwrap().remove(name);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_sees_four_characters_at_most() {
        assert_eq!(ends("Bearer abcdef1234"), "••••1234");
        assert_eq!(ends("1234567"), "••••", "four of seven would give most of it away");
        assert!(is_masked(&ends("Bearer abcdef1234")) && !is_masked("Bearer x"));
    }
}
