//! Desktop application preferences (tray close behavior, desktop notifications, start at login).
//! Stored in `<home_dir>/desktop-prefs.json` so both the desktop shell (`catbot-app`) and the
//! Settings UI (`GET`/`PUT /rpc/v1/desktop/prefs`) stay in sync.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

const PREFS_FILE: &str = "desktop-prefs.json";

fn yes() -> bool {
    true
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesktopPrefs {
    /// When true and a tray icon is active, closing the window hides it to the tray so bots,
    /// schedules, and alerts keep working.
    #[serde(default = "yes")]
    pub keep_in_tray: bool,
    /// Show a desktop notification when a bot finishes a turn while the window is unfocused.
    #[serde(default = "yes")]
    pub notify_finished: bool,
    /// Show a desktop notification when a bot asks for approval while the window is unfocused.
    #[serde(default = "yes")]
    pub notify_asking: bool,
    /// Show a desktop notification when a bot posts a message to your Inbox while unfocused.
    #[serde(default = "yes")]
    pub notify_messages: bool,
}

impl Default for DesktopPrefs {
    fn default() -> Self {
        Self {
            keep_in_tray: true,
            notify_finished: true,
            notify_asking: true,
            notify_messages: true,
        }
    }
}

impl DesktopPrefs {
    pub fn path(home_dir: &Path) -> PathBuf {
        home_dir.join(PREFS_FILE)
    }

    pub fn load(home_dir: &Path) -> Self {
        std::fs::read_to_string(Self::path(home_dir))
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, home_dir: &Path) -> std::io::Result<()> {
        std::fs::create_dir_all(home_dir)?;
        let json = serde_json::to_string_pretty(self).map_err(std::io::Error::other)?;
        std::fs::write(Self::path(home_dir), json)
    }
}

/// Start-at-login registration: `~/.config/autostart/catbot-v2.desktop` on Linux (separate from
/// Catbot V1's `catbot.desktop`), or the `CatbotV2` Run registry key on Windows. Launches with
/// `--hidden` so Catbot V2 starts quietly in the system tray.
pub mod autostart {
    use std::path::{Path, PathBuf};

    fn resolve_live_exe(path: PathBuf) -> PathBuf {
        if path.is_file() {
            return path;
        }
        if let Some(clean) = path.to_string_lossy().strip_suffix(" (deleted)") {
            let candidate = PathBuf::from(clean);
            if candidate.is_file() {
                return candidate;
            }
        }
        path
    }

    /// Best path to invoke for Catbot V2 at login.
    pub fn program() -> Option<PathBuf> {
        if let Some(image) = std::env::var_os("APPIMAGE").filter(|a| !a.is_empty()) {
            return Some(PathBuf::from(image));
        }
        let exe = resolve_live_exe(std::env::current_exe().ok()?);
        // If invoked from catbot-server / tests, look beside it for catbot-v2.
        if exe.file_stem().and_then(|s| s.to_str()) != Some("catbot-v2")
            && let Some(sibling) = exe.parent().map(|d| d.join(if cfg!(windows) { "catbot-v2.exe" } else { "catbot-v2" }))
            && sibling.is_file()
        {
            return Some(sibling);
        }
        Some(exe)
    }

    #[cfg(not(windows))]
    fn xdg_config_home() -> Option<PathBuf> {
        if let Some(cfg) = std::env::var_os("XDG_CONFIG_HOME").filter(|d| !d.is_empty()) {
            return Some(PathBuf::from(cfg));
        }
        std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config"))
    }

    #[cfg(not(windows))]
    pub fn entry_in(config_home: &Path) -> PathBuf {
        config_home.join("autostart").join("catbot-v2.desktop")
    }

    #[cfg(not(windows))]
    pub fn is_on_in(config_home: &Path) -> bool {
        entry_in(config_home).is_file()
    }

    #[cfg(not(windows))]
    pub fn set_in(config_home: &Path, on: bool, program_path: &Path) -> std::io::Result<()> {
        let entry = entry_in(config_home);
        if !on {
            return match std::fs::remove_file(&entry) {
                Err(err) if err.kind() != std::io::ErrorKind::NotFound => Err(err),
                _ => Ok(()),
            };
        }
        if let Some(dir) = entry.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let exec = program_path
            .to_string_lossy()
            .replace('%', "%%")
            .replace('"', "\\\"");
        std::fs::write(
            &entry,
            format!(
                "[Desktop Entry]\nType=Application\nName=Catbot V2\nComment=Starts Catbot V2 in the tray\nExec=\"{exec}\" --hidden\nIcon=catbot-v2\nTerminal=false\nX-GNOME-Autostart-enabled=true\n"
            ),
        )
    }

    #[cfg(not(windows))]
    pub fn is_on() -> bool {
        xdg_config_home().is_some_and(|dir| is_on_in(&dir))
    }

    #[cfg(not(windows))]
    pub fn set(on: bool) -> std::io::Result<()> {
        let cfg = xdg_config_home().ok_or_else(|| std::io::Error::other("no home folder"))?;
        let prog = program().ok_or_else(|| std::io::Error::other("cannot locate catbot-v2 executable"))?;
        set_in(&cfg, on, &prog)
    }

    #[cfg(windows)]
    const RUN: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";

    #[cfg(windows)]
    fn reg(args: &[&str]) -> std::io::Result<bool> {
        use std::os::windows::process::CommandExt;
        let status = std::process::Command::new("reg")
            .args(args)
            .creation_flags(0x0800_0000)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()?;
        Ok(status.success())
    }

    #[cfg(windows)]
    pub fn is_on() -> bool {
        reg(&["query", RUN, "/v", "CatbotV2"]).unwrap_or(false)
    }

    #[cfg(windows)]
    pub fn set(on: bool) -> std::io::Result<()> {
        if !on {
            let _ = reg(&["delete", RUN, "/v", "CatbotV2", "/f"])?;
            return Ok(());
        }
        let prog = program().ok_or_else(|| std::io::Error::other("cannot locate catbot-v2 executable"))?;
        let value = format!("\"{}\" --hidden", prog.display());
        if reg(&["add", RUN, "/v", "CatbotV2", "/t", "REG_SZ", "/d", &value, "/f"])? {
            Ok(())
        } else {
            Err(std::io::Error::other("reg add refused"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_prefs_round_trip_and_default_cleanly() {
        let tmp = tempfile::tempdir().unwrap();
        let def = DesktopPrefs::load(tmp.path());
        assert_eq!(def, DesktopPrefs::default());

        let updated = DesktopPrefs {
            keep_in_tray: false,
            notify_finished: false,
            notify_asking: true,
            notify_messages: false,
        };
        updated.save(tmp.path()).unwrap();
        assert_eq!(DesktopPrefs::load(tmp.path()), updated);

        // Partial older JSON fills new fields with true.
        std::fs::write(DesktopPrefs::path(tmp.path()), r#"{"keep_in_tray":false}"#).unwrap();
        let partial = DesktopPrefs::load(tmp.path());
        assert!(!partial.keep_in_tray && partial.notify_finished && partial.notify_asking && partial.notify_messages);
    }

    #[cfg(not(windows))]
    #[test]
    fn autostart_entry_creates_and_removes_cleanly() {
        let tmp = tempfile::tempdir().unwrap();
        assert!(!autostart::is_on_in(tmp.path()));
        autostart::set_in(tmp.path(), true, Path::new("/opt/catbot/catbot-v2")).unwrap();
        assert!(autostart::is_on_in(tmp.path()));
        let text = std::fs::read_to_string(autostart::entry_in(tmp.path())).unwrap();
        assert!(text.contains("Name=Catbot V2") && text.contains("Exec=\"/opt/catbot/catbot-v2\" --hidden") && text.contains("Icon=catbot-v2"), "{text}");
        autostart::set_in(tmp.path(), false, Path::new("/opt/catbot/catbot-v2")).unwrap();
        assert!(!autostart::is_on_in(tmp.path()));
        // Removing twice is idempotent.
        autostart::set_in(tmp.path(), false, Path::new("/opt/catbot/catbot-v2")).unwrap();
    }
}
