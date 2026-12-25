//! Sign-in keys in one file that only this user can read (`keys.store/v1`).

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use keys_port::KeyStorePort;

pub struct FileKeyBox {
    path: PathBuf,
    // One change at a time: each reads the file, changes it and writes it whole.
    turn: Mutex<()>,
}

impl FileKeyBox {
    pub fn new(path: PathBuf) -> Self {
        Self { path, turn: Mutex::new(()) }
    }

    fn read(&self) -> Result<BTreeMap<String, String>, String> {
        match std::fs::read_to_string(&self.path) {
            Ok(text) => serde_json::from_str(&text).map_err(|_| format!("{} doesn't read as keys; move it away to start again", self.path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(BTreeMap::new()),
            Err(e) => Err(format!("couldn't read the saved keys: {e}")),
        }
    }

    fn write(&self, keys: &BTreeMap<String, String>) -> Result<(), String> {
        let work = || -> std::io::Result<()> {
            let dir = self.path.parent().unwrap_or(Path::new("."));
            private_dir(dir)?;
            let fresh = self.path.with_extension("new");
            let _ = std::fs::remove_file(&fresh);
            let mut file = private_file(&fresh)?;
            file.write_all(serde_json::to_string_pretty(keys)?.as_bytes())?;
            file.sync_all()?;
            std::fs::rename(&fresh, &self.path)
        };
        work().map_err(|e| format!("couldn't save the key: {e}"))
    }
}

fn private_dir(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

/// A new file, closed to others from its first byte.
fn private_file(path: &Path) -> std::io::Result<std::fs::File> {
    let mut open = std::fs::OpenOptions::new();
    open.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        open.mode(0o600);
    }
    open.open(path)
}

impl KeyStorePort for FileKeyBox {
    fn get(&self, name: &str) -> Result<Option<String>, String> {
        let _turn = self.turn.lock().unwrap_or_else(|p| p.into_inner());
        Ok(self.read()?.remove(name))
    }

    fn set(&self, name: &str, value: &str) -> Result<(), String> {
        let _turn = self.turn.lock().unwrap_or_else(|p| p.into_inner());
        let mut keys = self.read()?;
        keys.insert(name.into(), value.into());
        self.write(&keys)
    }

    fn remove(&self, name: &str) -> Result<(), String> {
        let _turn = self.turn.lock().unwrap_or_else(|p| p.into_inner());
        let mut keys = self.read()?;
        if keys.remove(name).is_none() {
            return Ok(());
        }
        self.write(&keys)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn keys_last_in_a_file_only_this_user_reads() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("secrets/connections.json");
        FileKeyBox::new(path.clone()).set("mail/work/password", "right").unwrap();
        let again = FileKeyBox::new(path.clone());
        assert_eq!(again.get("mail/work/password").unwrap().as_deref(), Some("right"));
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(std::fs::metadata(path.parent().unwrap()).unwrap().permissions().mode() & 0o777, 0o700);
        again.remove("mail/work/password").unwrap();
        assert_eq!(again.get("mail/work/password").unwrap(), None);
    }

    #[test]
    fn a_damaged_file_is_not_written_over() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("k.json");
        std::fs::write(&path, "{ cut sho").unwrap();
        let keys = FileKeyBox::new(path.clone());
        assert!(keys.get("a").is_err() && keys.set("a", "b").is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{ cut sho");
    }
}
