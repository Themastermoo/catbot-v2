//! Catbot-managed standalone Mozilla Firefox installer and runtime locator.
//!
//! Mirrors Catbot Studio V2's managed ComfyUI layout: Catbot owns an isolated copy of
//! official Mozilla Firefox inside `<home_dir>/firefox/runtime/` and a dedicated profile in
//! `<home_dir>/firefox/profile/`. This avoids Linux Snap `/tmp` / `.local` sandboxing,
//! never touches or locks the user's personal Firefox profile, and works cleanly on fresh
//! Windows or Linux machines.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;

use chrono::Utc;
use serde::{Deserialize, Serialize};
use thiserror::Error;

#[cfg(all(unix, not(target_os = "macos")))]
const LINUX64_URL: &str =
    "https://download.mozilla.org/?product=firefox-latest-ssl&os=linux64&lang=en-US";
#[cfg(target_os = "windows")]
const WIN64_URL: &str =
    "https://download.mozilla.org/?product=firefox-latest-ssl&os=win64&lang=en-US";
#[cfg(target_os = "macos")]
const MACOS_URL: &str =
    "https://download.mozilla.org/?product=firefox-latest-ssl&os=osx&lang=en-US";

#[derive(Debug, Error)]
pub enum ManagedError {
    #[error("network error downloading Firefox: {0}")]
    Network(String),
    #[error("failed to install Firefox: {0}")]
    Install(String),
    #[error("i/o error: {0}")]
    Io(#[from] std::io::Error),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ManagedInstallMeta {
    pub version: String,
    pub source: String,
    pub installed_at: String,
    pub executable: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum InstallStage {
    Idle,
    Downloading,
    Extracting,
    Ready,
    Error,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InstallProgress {
    pub stage: InstallStage,
    pub message: String,
    pub downloaded_bytes: u64,
    pub total_bytes: Option<u64>,
    pub percent: Option<u8>,
}

impl Default for InstallProgress {
    fn default() -> Self {
        Self {
            stage: InstallStage::Idle,
            message: String::new(),
            downloaded_bytes: 0,
            total_bytes: None,
            percent: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FirefoxRuntimeInfo {
    pub managed_installed: bool,
    pub managed_path: Option<String>,
    pub managed_version: Option<String>,
    pub system_path: Option<String>,
    pub system_is_snap: bool,
    pub profile_dir: String,
    pub runtime_dir: String,
}

pub fn runtime_dir(firefox_root: &Path) -> PathBuf {
    firefox_root.join("runtime")
}

pub fn profile_dir(firefox_root: &Path) -> PathBuf {
    firefox_root.join("profile")
}

pub fn meta_path(firefox_root: &Path) -> PathBuf {
    firefox_root.join("install.json")
}

/// Locates Catbot's own managed Firefox binary inside `<firefox_root>/runtime/`.
pub fn find_managed_binary(firefox_root: &Path) -> Option<PathBuf> {
    let rt = runtime_dir(firefox_root);
    let candidates = [
        rt.join("firefox").join("firefox"),
        rt.join("firefox").join("firefox.exe"),
        rt.join("firefox.exe"),
        rt.join("Firefox.app")
            .join("Contents")
            .join("MacOS")
            .join("firefox"),
    ];
    candidates.into_iter().find(|p| p.is_file())
}

/// Locates a system Firefox binary as an optional fallback when offline.
pub fn find_system_binary() -> Option<(PathBuf, bool)> {
    #[cfg(target_os = "windows")]
    {
        let mut candidates = vec![
            PathBuf::from(r"C:\Program Files\Mozilla Firefox\firefox.exe"),
            PathBuf::from(r"C:\Program Files (x86)\Mozilla Firefox\firefox.exe"),
        ];
        if let Ok(local) = std::env::var("LOCALAPPDATA") {
            candidates.push(PathBuf::from(local).join("Mozilla Firefox").join("firefox.exe"));
        }
        for c in candidates {
            if c.is_file() {
                return Some((c, false));
            }
        }
        None
    }
    #[cfg(target_os = "macos")]
    {
        let app = PathBuf::from("/Applications/Firefox.app/Contents/MacOS/firefox");
        if app.is_file() {
            return Some((app, false));
        }
        None
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        // Prefer non-snap Firefox first (Debian/Fedora/Arch native binaries).
        let native_candidates = [
            "/usr/lib/firefox/firefox",
            "/usr/lib64/firefox/firefox",
            "/opt/firefox/firefox",
            "/usr/local/bin/firefox",
        ];
        for p in native_candidates {
            let pb = PathBuf::from(p);
            if pb.is_file() {
                return Some((pb, false));
            }
        }
        if let Some(found) = which_in_path("firefox") {
            let is_snap = is_snap_firefox(&found);
            return Some((found, is_snap));
        }
        None
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
fn which_in_path(bin: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(bin);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

#[cfg(all(unix, not(target_os = "macos")))]
fn is_snap_firefox(bin: &Path) -> bool {
    if bin.to_string_lossy().contains("/snap/") {
        return true;
    }
    if let Ok(content) = fs::read_to_string(bin) {
        return content.contains("/snap/bin/firefox") || content.contains("exec snap run firefox");
    }
    false
}

/// Inspects managed + system Firefox availability.
pub fn inspect_runtime(firefox_root: &Path) -> FirefoxRuntimeInfo {
    let managed_bin = find_managed_binary(firefox_root);
    let managed_version = managed_bin.as_ref().and_then(|_| {
        fs::read_to_string(meta_path(firefox_root))
            .ok()
            .and_then(|raw| serde_json::from_str::<ManagedInstallMeta>(&raw).ok())
            .map(|m| m.version)
    });
    let sys = find_system_binary();
    FirefoxRuntimeInfo {
        managed_installed: managed_bin.is_some(),
        managed_path: managed_bin.map(|p| p.to_string_lossy().into_owned()),
        managed_version,
        system_path: sys.as_ref().map(|(p, _)| p.to_string_lossy().into_owned()),
        system_is_snap: sys.map(|(_, snap)| snap).unwrap_or(false),
        profile_dir: profile_dir(firefox_root).to_string_lossy().into_owned(),
        runtime_dir: runtime_dir(firefox_root).to_string_lossy().into_owned(),
    }
}

/// Writes Catbot's isolated Firefox profile `user.js` configuring Marionette port & dark theme.
pub fn prepare_profile(profile: &Path, marionette_port: u16) -> std::io::Result<()> {
    fs::create_dir_all(profile)?;
    let user_js = format!(
        r#"// Managed by Catbot V2 (firefox-pane)
user_pref("marionette.port", {marionette_port});
user_pref("marionette.log.level", "Fatal");
user_pref("browser.shell.checkDefaultBrowser", false);
user_pref("browser.startup.homepage_override.mstone", "ignore");
user_pref("browser.startup.page", 0);
user_pref("browser.newtabpage.enabled", false);
user_pref("browser.tabs.warnOnClose", false);
user_pref("browser.sessionstore.resume_from_crash", false);
user_pref("toolkit.telemetry.reportingpolicy.firstRun", false);
user_pref("datareporting.policy.dataSubmissionPolicyBypassNotification", true);
user_pref("layout.css.prefers-color-scheme.content-override", 0);
user_pref("ui.systemUsesDarkTheme", 1);
user_pref("general.smoothScroll", false);
user_pref("dom.disable_open_during_load", false);
user_pref("app.update.auto", false);
user_pref("app.update.enabled", false);
"#
    );
    fs::write(profile.join("user.js"), user_js)?;
    // Remove stale lock files if a previous process crashed hard.
    for lock in ["parent.lock", ".parentlock", "lock"] {
        let _ = fs::remove_file(profile.join(lock));
    }
    Ok(())
}

/// Probes a Firefox binary's version string (`Mozilla Firefox 136.0`).
pub fn probe_version(binary: &Path) -> Option<String> {
    let mut cmd = Command::new(binary);
    cmd.arg("--version");
    hide_window(&mut cmd);
    let out = cmd.output().ok()?;
    let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if text.is_empty() { None } else { Some(text) }
}

/// Downloads and installs Catbot's own standalone copy of Mozilla Firefox into `<firefox_root>/runtime/`.
pub async fn install_managed_firefox<F>(
    firefox_root: &Path,
    mut on_progress: F,
) -> Result<ManagedInstallMeta, ManagedError>
where
    F: FnMut(InstallProgress) + Send,
{
    fs::create_dir_all(firefox_root)?;
    let dl_dir = firefox_root.join("downloads");
    fs::create_dir_all(&dl_dir)?;

    let url = platform_download_url();
    on_progress(InstallProgress {
        stage: InstallStage::Downloading,
        message: "Connecting to Mozilla Firefox release server…".into(),
        downloaded_bytes: 0,
        total_bytes: None,
        percent: Some(0),
    });

    let client = reqwest::Client::builder()
        .user_agent("CatbotV2/0.2 (firefox-pane)")
        .build()
        .map_err(|e| ManagedError::Network(e.to_string()))?;

    let mut resp = client
        .get(url)
        .send()
        .await
        .map_err(|e| ManagedError::Network(e.to_string()))?;

    if !resp.status().is_success() {
        return Err(ManagedError::Network(format!(
            "Mozilla download returned HTTP {}",
            resp.status()
        )));
    }

    let final_url = resp.url().to_string();
    let total = resp.content_length();
    let filename = infer_download_filename(&final_url);
    let archive_path = dl_dir.join(&filename);
    let mut file = fs::File::create(&archive_path)?;

    let mut downloaded: u64 = 0;
    let mut last_pct: u8 = 255;

    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|e| ManagedError::Network(e.to_string()))?
    {
        file.write_all(&chunk)?;
        downloaded += chunk.len() as u64;
        let pct = total.and_then(|t| {
            downloaded
                .saturating_mul(100)
                .checked_div(t)
                .map(|v| v.min(100) as u8)
        });
        if pct.unwrap_or(0) != last_pct || downloaded % (2 * 1024 * 1024) < chunk.len() as u64 {
            last_pct = pct.unwrap_or(0);
            let mb = downloaded as f64 / (1024.0 * 1024.0);
            let msg = if let Some(t) = total {
                format!(
                    "Downloading official Mozilla Firefox ({mb:.1} / {:.1} MB)…",
                    t as f64 / (1024.0 * 1024.0)
                )
            } else {
                format!("Downloading official Mozilla Firefox ({mb:.1} MB)…")
            };
            on_progress(InstallProgress {
                stage: InstallStage::Downloading,
                message: msg,
                downloaded_bytes: downloaded,
                total_bytes: total,
                percent: pct,
            });
        }
    }
    file.flush()?;
    drop(file);

    on_progress(InstallProgress {
        stage: InstallStage::Extracting,
        message: "Installing Catbot's standalone Firefox runtime…".into(),
        downloaded_bytes: downloaded,
        total_bytes: total,
        percent: Some(100),
    });

    let rt = runtime_dir(firefox_root);
    let archive_clone = archive_path.clone();
    let rt_clone = rt.clone();
    tokio::task::spawn_blocking(move || extract_platform_archive(&archive_clone, &rt_clone))
        .await
        .map_err(|e| ManagedError::Install(e.to_string()))??;

    // Clean up downloaded archive to save disk space.
    let _ = fs::remove_file(&archive_path);

    let bin = find_managed_binary(firefox_root).ok_or_else(|| {
        ManagedError::Install(format!(
            "Firefox extracted into {} but the firefox executable was not found.",
            rt.display()
        ))
    })?;

    let version = probe_version(&bin).unwrap_or_else(|| "Mozilla Firefox (Managed)".into());
    let meta = ManagedInstallMeta {
        version,
        source: final_url,
        installed_at: Utc::now().to_rfc3339(),
        executable: bin.to_string_lossy().into_owned(),
    };
    fs::write(
        meta_path(firefox_root),
        serde_json::to_string_pretty(&meta).unwrap_or_default(),
    )?;

    on_progress(InstallProgress {
        stage: InstallStage::Ready,
        message: format!("Installed {}", meta.version),
        downloaded_bytes: downloaded,
        total_bytes: total,
        percent: Some(100),
    });

    Ok(meta)
}

fn platform_download_url() -> &'static str {
    #[cfg(target_os = "windows")]
    {
        WIN64_URL
    }
    #[cfg(target_os = "macos")]
    {
        MACOS_URL
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        LINUX64_URL
    }
}

fn infer_download_filename(final_url: &str) -> String {
    let lower = final_url.to_ascii_lowercase();
    if lower.ends_with(".tar.xz") {
        "firefox.tar.xz".into()
    } else if lower.ends_with(".tar.bz2") {
        "firefox.tar.bz2".into()
    } else if lower.ends_with(".exe") {
        "firefox-setup.exe".into()
    } else if lower.ends_with(".dmg") {
        "firefox.dmg".into()
    } else {
        #[cfg(target_os = "windows")]
        {
            "firefox-setup.exe".into()
        }
        #[cfg(target_os = "macos")]
        {
            "firefox.dmg".into()
        }
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            "firefox.tar.xz".into()
        }
    }
}

fn extract_platform_archive(archive: &Path, runtime: &Path) -> Result<(), ManagedError> {
    if runtime.exists() {
        let _ = fs::remove_dir_all(runtime);
    }
    fs::create_dir_all(runtime)?;

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let out = Command::new("tar")
            .arg("-xf")
            .arg(archive)
            .arg("-C")
            .arg(runtime)
            .output()?;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr);
            return Err(ManagedError::Install(format!("tar extraction failed: {err}")));
        }
        Ok(())
    }

    #[cfg(target_os = "windows")]
    {
        // Official Mozilla Firefox NSIS installer supports silent install into a private directory
        // without creating Start Menu / Desktop / Taskbar shortcuts or touching system Firefox.
        let install_arg = format!("/InstallDirectoryPath={}", runtime.display());
        let mut cmd = Command::new(archive);
        cmd.args([
            "/S",
            &install_arg,
            "/DesktopShortcut=false",
            "/StartMenuShortcut=false",
            "/TaskbarShortcut=false",
            "/MaintenanceService=false",
        ]);
        hide_window(&mut cmd);
        let out = cmd.output()?;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr);
            return Err(ManagedError::Install(format!(
                "Firefox silent installer exited with {}: {err}",
                out.status
            )));
        }
        Ok(())
    }

    #[cfg(target_os = "macos")]
    {
        let mount_dir = runtime.join("_dmg_mount");
        fs::create_dir_all(&mount_dir)?;
        let attach = Command::new("hdiutil")
            .args([
                "attach",
                "-nobrowse",
                "-readonly",
                "-mountpoint",
                &mount_dir.to_string_lossy(),
                &archive.to_string_lossy(),
            ])
            .output()?;
        if !attach.status.success() {
            return Err(ManagedError::Install("hdiutil attach failed".into()));
        }
        let cp = Command::new("cp")
            .args([
                "-R",
                &mount_dir.join("Firefox.app").to_string_lossy(),
                &runtime.join("Firefox.app").to_string_lossy(),
            ])
            .output();
        let _ = Command::new("hdiutil")
            .args(["detach", &mount_dir.to_string_lossy(), "-quiet"])
            .output();
        let _ = fs::remove_dir_all(&mount_dir);
        let out = cp?;
        if !out.status.success() {
            return Err(ManagedError::Install("copying Firefox.app failed".into()));
        }
        Ok(())
    }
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
