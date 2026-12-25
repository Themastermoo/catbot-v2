//! Catbot's add-on for Blender: finding Blender's settings folders and putting it there.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

const ADDON: &str = include_str!("../addon/catbot_bridge.py");
const ADDON_FILE: &str = "catbot_bridge.py";
const CONFIG_FILE: &str = "catbot_bridge.json";
/// The add-on's version this Catbot carries (its `BRIDGE_VERSION`).
pub(crate) const BRIDGE_VERSION: u64 = 2;

/// The folders Blender keeps its settings in for this user (each holds a folder per version).
pub fn usual_roots() -> Vec<PathBuf> {
    if cfg!(windows) {
        return std::env::var_os("APPDATA").map(|a| Path::new(&a).join("Blender Foundation").join("Blender")).into_iter().collect();
    }
    let Some(home) = std::env::var_os("HOME").map(PathBuf::from) else { return vec![] };
    if cfg!(target_os = "macos") {
        return vec![home.join("Library/Application Support/Blender")];
    }
    let config = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).unwrap_or_else(|| home.join(".config"));
    // Flatpak and Snap keep their own.
    vec![config.join("blender"), home.join(".var/app/org.blender.Blender/config/blender"), home.join("snap/blender/current/.config/blender")]
}

/// "4.2", "5.3": a Blender version folder's name.
fn is_version(name: &str) -> bool {
    let mut parts = name.split('.');
    let (Some(a), Some(b), None) = (parts.next(), parts.next(), parts.next()) else { return false };
    !a.is_empty() && !b.is_empty() && a.chars().all(|c| c.is_ascii_digit()) && b.chars().all(|c| c.is_ascii_digit())
}

fn version_key(name: &str) -> (u32, u32) {
    let mut parts = name.split('.').map(|p| p.parse().unwrap_or(0));
    (parts.next().unwrap_or(0), parts.next().unwrap_or(0))
}

/// Blender's version folders here, newest first.
pub(crate) fn version_folders(roots: &[PathBuf]) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = roots
        .iter()
        .filter_map(|root| std::fs::read_dir(root).ok())
        .flatten()
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()) && e.file_name().to_str().is_some_and(is_version))
        .map(|e| e.path())
        .collect();
    found.sort_by_key(|p| std::cmp::Reverse(version_key(p.file_name().and_then(|n| n.to_str()).unwrap_or(""))));
    found
}

pub(crate) fn addons_folder(version: &Path) -> PathBuf {
    version.join("scripts").join("addons")
}

/// The port and key of an add-on that is there already, put there by another Catbot.
pub(crate) fn there_already(versions: &[PathBuf]) -> Option<(u16, String)> {
    versions.iter().find_map(|v| {
        let found: Value = serde_json::from_str(&std::fs::read_to_string(addons_folder(v).join(CONFIG_FILE)).ok()?).ok()?;
        let key = found["key"].as_str().filter(|k| k.len() >= 32)?;
        Some((u16::try_from(found["port"].as_u64()?).ok()?, key.to_string()))
    })
}

/// Puts the add-on and its key into every one of these folders.
pub(crate) fn install(versions: &[PathBuf], port: u16, key: &str) -> Result<(), String> {
    use std::io::Write;
    let config = serde_json::to_string_pretty(&json!({ "port": port, "key": key })).unwrap_or_default();
    for version in versions {
        let addons = addons_folder(version);
        let failed = |e: std::io::Error| format!("couldn't put the add-on into {}: {e}", addons.display());
        std::fs::create_dir_all(&addons).map_err(failed)?;
        std::fs::write(addons.join(ADDON_FILE), ADDON).map_err(failed)?;
        // Made anew, so that it's closed to others from its first byte.
        let file = addons.join(CONFIG_FILE);
        let _ = std::fs::remove_file(&file);
        let mut open = std::fs::OpenOptions::new();
        open.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut open, 0o600);
        open.open(&file).and_then(|mut f| f.write_all(config.as_bytes())).map_err(failed)?;
    }
    Ok(())
}

pub(crate) fn uninstall(versions: &[PathBuf]) {
    for version in versions {
        let addons = addons_folder(version);
        let _ = std::fs::remove_file(addons.join(ADDON_FILE));
        let _ = std::fs::remove_file(addons.join(CONFIG_FILE));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_folders_are_told_apart_and_the_addon_matches() {
        assert!(is_version("5.3") && is_version("4.10") && !is_version("config") && !is_version("5") && !is_version("5.3.1"));
        assert!(version_key("4.10") > version_key("4.2"));
        assert!(ADDON.contains(&format!("BRIDGE_VERSION = {BRIDGE_VERSION}")) && ADDON.contains("\"127.0.0.1\""));
    }
}
