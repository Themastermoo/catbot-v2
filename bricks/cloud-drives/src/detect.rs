//! Auto-detection of installed cloud drive sync folders and `rclone` remotes on Windows, Linux, and macOS.

use std::path::PathBuf;
use std::process::Command;

use serde::Serialize;

use crate::store::{CloudProvider, ConnectionMode, DetectedDrive};

#[derive(Debug, Clone, Serialize)]
pub struct DetectionReport {
    pub rclone_installed: bool,
    pub rclone_version: Option<String>,
    pub detected: Vec<DetectedDrive>,
}

pub fn hide_window(cmd: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(not(windows))]
    {
        let _ = cmd;
    }
}

pub fn user_home() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
}

/// Inspects local cloud sync folders (OneDrive, Google Drive, Proton Drive) and `rclone` remotes.
pub fn detect_local_drives() -> DetectionReport {
    let mut detected = Vec::new();
    let mut seen_paths = std::collections::HashSet::<String>::new();

    let mut push_folder = |provider: CloudProvider, label: &str, path: PathBuf, detail: &str| {
        if path.is_dir() {
            let clean = path.to_string_lossy().into_owned();
            if seen_paths.insert(clean.to_ascii_lowercase()) {
                detected.push(DetectedDrive {
                    provider,
                    mode: ConnectionMode::SyncFolder,
                    label: label.into(),
                    target: clean,
                    detail: detail.into(),
                });
            }
        }
    };

    // 1. OneDrive environment variables (Windows sets these automatically).
    for (var, label) in [
        ("OneDriveCommercial", "OneDrive (Work / Business)"),
        ("OneDriveConsumer", "OneDrive (Personal)"),
        ("OneDrive", "OneDrive"),
    ] {
        if let Some(p) = std::env::var_os(var).map(PathBuf::from) {
            push_folder(CloudProvider::OneDrive, label, p, "Detected Windows OneDrive sync folder");
        }
    }

    if let Some(home) = user_home() {
        // Common local sync folder locations across Windows, Linux, and macOS.
        for candidate in [home.join("OneDrive"), home.join("OneDrive - Personal")] {
            push_folder(CloudProvider::OneDrive, "OneDrive", candidate, "Detected local OneDrive folder");
        }
        for candidate in [
            home.join("Proton Drive"),
            home.join("ProtonDrive"),
            home.join("My files"),
        ] {
            if candidate.file_name().and_then(|n| n.to_str()) == Some("My files") {
                continue;
            }
            push_folder(
                CloudProvider::ProtonDrive,
                "Proton Drive",
                candidate,
                "Detected Proton Drive desktop sync folder",
            );
        }
        for candidate in [
            home.join("Google Drive"),
            home.join("GoogleDrive"),
            home.join("My Drive"),
        ] {
            push_folder(
                CloudProvider::GoogleDrive,
                "Google Drive",
                candidate,
                "Detected Google Drive desktop sync folder",
            );
        }

        // macOS FileProvider CloudStorage mounts
        let cloud_storage = home.join("Library").join("CloudStorage");
        if let Ok(rd) = std::fs::read_dir(&cloud_storage) {
            for entry in rd.flatten() {
                let p = entry.path();
                if !p.is_dir() {
                    continue;
                }
                let name = entry.file_name().to_string_lossy().into_owned();
                let lower = name.to_ascii_lowercase();
                if lower.starts_with("googledrive") {
                    push_folder(CloudProvider::GoogleDrive, &name, p, "Detected macOS Google Drive mount");
                } else if lower.starts_with("protondrive") {
                    push_folder(CloudProvider::ProtonDrive, &name, p, "Detected macOS Proton Drive mount");
                } else if lower.starts_with("onedrive") {
                    push_folder(CloudProvider::OneDrive, &name, p, "Detected macOS OneDrive mount");
                }
            }
        }
    }

    // Windows Google Drive for Desktop drive-letter mounts (e.g. G:\My Drive)
    #[cfg(windows)]
    {
        for letter in ['G', 'H', 'I', 'D', 'E'] {
            let p = PathBuf::from(format!("{letter}:\\My Drive"));
            push_folder(
                CloudProvider::GoogleDrive,
                &format!("Google Drive ({letter}:)"),
                p,
                "Detected Google Drive for Desktop virtual drive",
            );
        }
    }

    // 2. Detect `rclone` and its configured remotes (Google Drive, Proton Drive, OneDrive).
    let (rclone_installed, rclone_version) = probe_rclone_version();
    if rclone_installed {
        for (remote, rtype) in list_rclone_remotes() {
            let provider = match rtype.as_str() {
                "drive" => Some(CloudProvider::GoogleDrive),
                "protondrive" => Some(CloudProvider::ProtonDrive),
                "onedrive" => Some(CloudProvider::OneDrive),
                _ => None,
            };
            if let Some(prov) = provider {
                detected.push(DetectedDrive {
                    provider: prov,
                    mode: ConnectionMode::Rclone,
                    label: format!("{} ({remote})", prov.display_name()),
                    target: remote.clone(),
                    detail: format!("Configured rclone remote `{remote}:` ({rtype})"),
                });
            }
        }
    }

    DetectionReport {
        rclone_installed,
        rclone_version,
        detected,
    }
}

pub fn probe_rclone_version() -> (bool, Option<String>) {
    let mut cmd = Command::new("rclone");
    cmd.arg("version");
    hide_window(&mut cmd);
    let Ok(out) = cmd.output() else {
        return (false, None);
    };
    if !out.status.success() {
        return (false, None);
    }
    let first = String::from_utf8_lossy(&out.stdout)
        .lines()
        .next()
        .map(str::trim)
        .unwrap_or("")
        .to_string();
    (true, (!first.is_empty()).then_some(first))
}

fn list_rclone_remotes() -> Vec<(String, String)> {
    let mut cmd = Command::new("rclone");
    cmd.args(["listremotes", "--long"]);
    hide_window(&mut cmd);
    let Ok(out) = cmd.output() else {
        return Vec::new();
    };
    if !out.status.success() {
        return Vec::new();
    }
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|line| {
            let (name_part, type_part) = line.split_once(':')?;
            let name = name_part.trim().to_string();
            let rtype = type_part.trim().to_ascii_lowercase();
            (!name.is_empty() && !rtype.is_empty()).then_some((name, rtype))
        })
        .collect()
}
