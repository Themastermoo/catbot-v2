//! Catbot-managed embedded Firefox browser brick (`firefox.pane/v1`).
//!
//! Manages Catbot's own isolated Mozilla Firefox installation (`<home_dir>/firefox/runtime/`)
//! and profile (`<home_dir>/firefox/profile/`), drives it over loopback Marionette TCP,
//! streams interactive frames to the `🦊 Firefox` Fences card, and exposes bot tools so
//! any bot can open, read, and interact with webpages right inside Catbot V2.

pub mod managed;
pub mod marionette;
pub mod tools;

use std::net::TcpListener;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use thiserror::Error;
use tokio::sync::Mutex;
use tokio::time::sleep;

use crate::managed::{
    FirefoxRuntimeInfo, InstallProgress, InstallStage, find_managed_binary, find_system_binary,
    hide_window, inspect_runtime, install_managed_firefox, prepare_profile,
};
use crate::marionette::{MarionetteClient, MarionetteError};

pub const CONTRACT: &str = "firefox.pane/v1";

const DEFAULT_HOME_URL: &str = "about:blank";
const DEFAULT_WIDTH: u32 = 1024;
const DEFAULT_HEIGHT: u32 = 700;

/// Callback invoked whenever Firefox state or active page changes (`topic`, `payload`).
pub type NotifyChange = Arc<dyn Fn(&str, Value) + Send + Sync>;

/// Callback to store a PNG screenshot on Catbot's Asset Bus.
pub type KeepScreenshot =
    Arc<dyn Fn(&str, Vec<u8>) -> Result<uuid::Uuid, String> + Send + Sync>;

#[derive(Debug, Error)]
pub enum FirefoxError {
    #[error("Catbot Firefox is not installed yet. Click \"Install Catbot Firefox\" in the Firefox card first.")]
    NotInstalled,
    #[error("Catbot Firefox is not running. Click Boot (or call browser_open) first.")]
    NotRunning,
    #[error("invalid URL: {0}")]
    BadUrl(String),
    #[error("failed to launch Firefox: {0}")]
    Launch(String),
    #[error("Firefox driver error: {0}")]
    Driver(#[from] MarionetteError),
    #[error("install error: {0}")]
    Install(#[from] managed::ManagedError),
    #[error("i/o error: {0}")]
    Io(#[from] std::io::Error),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TabInfo {
    pub handle: String,
    pub title: String,
    pub url: String,
    pub active: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PageSnapshot {
    pub url: String,
    pub title: String,
    pub text: String,
    pub links: Vec<PageLink>,
    pub scroll_y: i64,
    pub scroll_height: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PageLink {
    pub text: String,
    pub href: String,
    pub x: i32,
    pub y: i32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FirefoxStatus {
    pub running: bool,
    pub using_managed: bool,
    pub url: String,
    pub title: String,
    pub viewport_width: u32,
    pub viewport_height: u32,
    pub tabs: Vec<TabInfo>,
    pub active_tab: Option<String>,
    pub last_actor: Option<String>,
    pub frame_seq: u64,
    pub runtime: FirefoxRuntimeInfo,
    pub install: InstallProgress,
    pub last_error: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum InputEvent {
    Click {
        x: i32,
        y: i32,
        #[serde(default)]
        button: u32,
        #[serde(default)]
        double: bool,
    },
    Scroll {
        x: i32,
        y: i32,
        #[serde(default)]
        delta_x: i32,
        #[serde(default)]
        delta_y: i32,
    },
    Key {
        key: String,
        #[serde(default)]
        ctrl: bool,
        #[serde(default)]
        alt: bool,
        #[serde(default)]
        shift: bool,
    },
    Type {
        text: String,
    },
}

struct RunningBrowser {
    child: Child,
    client: MarionetteClient,
    using_managed: bool,
    url: String,
    title: String,
    viewport_width: u32,
    viewport_height: u32,
    tabs: Vec<TabInfo>,
    active_tab: Option<String>,
    last_actor: Option<String>,
    last_frame: Vec<u8>,
    last_frame_at: Instant,
    frame_seq: u64,
}

impl Drop for RunningBrowser {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub struct FirefoxPane {
    firefox_root: PathBuf,
    session: Mutex<Option<RunningBrowser>>,
    install: Arc<RwLock<InstallProgress>>,
    last_error: Arc<RwLock<Option<String>>>,
    notify: Option<NotifyChange>,
}

impl FirefoxPane {
    pub fn new(firefox_root: PathBuf, notify: Option<NotifyChange>) -> Self {
        Self {
            firefox_root,
            session: Mutex::new(None),
            install: Arc::new(RwLock::new(InstallProgress::default())),
            last_error: Arc::new(RwLock::new(None)),
            notify,
        }
    }

    pub fn root_dir(&self) -> &PathBuf {
        &self.firefox_root
    }

    fn emit(&self, topic: &str, payload: Value) {
        if let Some(cb) = &self.notify {
            cb(topic, payload);
        }
    }

    fn set_error(&self, err: Option<String>) {
        if let Ok(mut guard) = self.last_error.write() {
            *guard = err;
        }
    }

    pub async fn status(&self) -> FirefoxStatus {
        let runtime = inspect_runtime(&self.firefox_root);
        let install = self
            .install
            .read()
            .map(|g| g.clone())
            .unwrap_or_default();
        let last_error = self.last_error.read().ok().and_then(|g| g.clone());

        let mut guard = self.session.lock().await;
        // Detect if the Firefox child process exited unexpectedly.
        if let Some(ref mut run) = *guard
            && let Ok(Some(_)) = run.child.try_wait()
        {
            *guard = None;
        }

        if let Some(ref run) = *guard {
            FirefoxStatus {
                running: true,
                using_managed: run.using_managed,
                url: run.url.clone(),
                title: run.title.clone(),
                viewport_width: run.viewport_width,
                viewport_height: run.viewport_height,
                tabs: run.tabs.clone(),
                active_tab: run.active_tab.clone(),
                last_actor: run.last_actor.clone(),
                frame_seq: run.frame_seq,
                runtime,
                install,
                last_error,
            }
        } else {
            FirefoxStatus {
                running: false,
                using_managed: runtime.managed_installed,
                url: String::new(),
                title: String::new(),
                viewport_width: DEFAULT_WIDTH,
                viewport_height: DEFAULT_HEIGHT,
                tabs: Vec::new(),
                active_tab: None,
                last_actor: None,
                frame_seq: 0,
                runtime,
                install,
                last_error,
            }
        }
    }

    /// Starts downloading & installing Catbot's own standalone Mozilla Firefox in the background.
    pub fn start_install(self: &Arc<Self>) -> Result<InstallProgress, FirefoxError> {
        {
            let guard = self.install.read().unwrap();
            if matches!(
                guard.stage,
                InstallStage::Downloading | InstallStage::Extracting
            ) {
                return Ok(guard.clone());
            }
        }

        let initial = InstallProgress {
            stage: InstallStage::Downloading,
            message: "Starting Mozilla Firefox download…".into(),
            downloaded_bytes: 0,
            total_bytes: None,
            percent: Some(0),
        };
        *self.install.write().unwrap() = initial.clone();
        self.set_error(None);
        self.emit("firefox.status", json!({ "install": initial }));

        let pane = Arc::clone(self);
        tokio::spawn(async move {
            let root = pane.firefox_root.clone();
            let progress_slot = Arc::clone(&pane.install);
            let notify = pane.notify.clone();

            let res = install_managed_firefox(&root, move |prog| {
                if let Ok(mut g) = progress_slot.write() {
                    *g = prog.clone();
                }
                if let Some(cb) = &notify {
                    cb("firefox.status", json!({ "install": prog }));
                }
            })
            .await;

            match res {
                Ok(meta) => {
                    pane.set_error(None);
                    pane.emit(
                        "firefox.status",
                        json!({
                            "installed": true,
                            "version": meta.version
                        }),
                    );
                }
                Err(e) => {
                    let msg = e.to_string();
                    pane.set_error(Some(msg.clone()));
                    let failed = InstallProgress {
                        stage: InstallStage::Error,
                        message: msg,
                        downloaded_bytes: 0,
                        total_bytes: None,
                        percent: None,
                    };
                    if let Ok(mut g) = pane.install.write() {
                        *g = failed.clone();
                    }
                    pane.emit("firefox.status", json!({ "install": failed }));
                }
            }
        });

        Ok(initial)
    }

    /// Boots Catbot's embedded Firefox (prefers Catbot's own managed runtime, with optional system fallback).
    pub async fn start(
        &self,
        initial_url: Option<&str>,
        allow_system_fallback: bool,
    ) -> Result<FirefoxStatus, FirefoxError> {
        {
            let mut guard = self.session.lock().await;
            if let Some(ref mut run) = *guard {
                if matches!(run.child.try_wait(), Ok(None)) {
                    if let Some(u) = initial_url {
                        let clean = normalize_url(u)?;
                        run.client.navigate(&clean).await?;
                        refresh_metadata(run).await;
                    }
                    drop(guard);
                    return Ok(self.status().await);
                }
                *guard = None;
            }
        }

        let (binary, using_managed) = if let Some(managed) = find_managed_binary(&self.firefox_root)
        {
            (managed, true)
        } else if allow_system_fallback {
            if let Some((sys, is_snap)) = find_system_binary() {
                if is_snap {
                    return Err(FirefoxError::Launch(
                        "System Firefox is a Snap sandbox that cannot open Catbot's profile folder. Click \"Install Catbot Firefox\" to install Catbot's own standalone Firefox."
                            .into(),
                    ));
                }
                (sys, false)
            } else {
                return Err(FirefoxError::NotInstalled);
            }
        } else {
            return Err(FirefoxError::NotInstalled);
        };

        let port = pick_free_port()?;
        let profile = managed::profile_dir(&self.firefox_root);
        prepare_profile(&profile, port)?;

        let mut cmd = Command::new(&binary);
        cmd.arg("--headless")
            .arg("--marionette")
            .arg("--no-remote")
            .arg("--profile")
            .arg(&profile)
            .env("MOZ_HEADLESS_WIDTH", DEFAULT_WIDTH.to_string())
            .env("MOZ_HEADLESS_HEIGHT", DEFAULT_HEIGHT.to_string())
            .env("MOZ_DISABLE_CONTENT_SANDBOX", "0")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        hide_window(&mut cmd);

        let mut child = cmd
            .spawn()
            .map_err(|e| FirefoxError::Launch(format!("{}: {e}", binary.display())))?;

        // Wait for Firefox Marionette socket to come online (up to 15s).
        let deadline = Instant::now() + Duration::from_secs(15);
        let mut client_opt = None;
        let mut last_err = String::new();
        while Instant::now() < deadline {
            if let Ok(Some(exit)) = child.try_wait() {
                return Err(FirefoxError::Launch(format!(
                    "Firefox exited immediately ({exit})"
                )));
            }
            match MarionetteClient::connect(port).await {
                Ok(c) => {
                    client_opt = Some(c);
                    break;
                }
                Err(e) => {
                    last_err = e.to_string();
                    sleep(Duration::from_millis(160)).await;
                }
            }
        }

        let mut client = match client_opt {
            Some(c) => c,
            None => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(FirefoxError::Launch(format!(
                    "Timed out connecting to Firefox Marionette on port {port}: {last_err}"
                )));
            }
        };

        let _ = client.set_window_size(DEFAULT_WIDTH, DEFAULT_HEIGHT).await;

        let target_url = match initial_url {
            Some(u) if !u.trim().is_empty() => normalize_url(u)?,
            _ => DEFAULT_HOME_URL.to_string(),
        };
        if target_url != "about:blank" {
            let _ = client.navigate(&target_url).await;
        }

        let mut run = RunningBrowser {
            child,
            client,
            using_managed,
            url: target_url,
            title: String::new(),
            viewport_width: DEFAULT_WIDTH,
            viewport_height: DEFAULT_HEIGHT,
            tabs: Vec::new(),
            active_tab: None,
            last_actor: Some("user".into()),
            last_frame: Vec::new(),
            last_frame_at: Instant::now() - Duration::from_secs(10),
            frame_seq: 1,
        };
        refresh_metadata(&mut run).await;
        if let Ok(png) = run.client.take_screenshot().await {
            run.last_frame = png;
            run.last_frame_at = Instant::now();
            run.frame_seq += 1;
        }

        *self.session.lock().await = Some(run);
        self.set_error(None);
        let st = self.status().await;
        self.emit(
            "firefox.changed",
            json!({ "running": true, "url": st.url, "title": st.title, "auto_open": false }),
        );
        Ok(st)
    }

    pub async fn stop(&self) -> FirefoxStatus {
        let taken = self.session.lock().await.take();
        if let Some(mut run) = taken {
            run.client.delete_session().await;
            drop(run); // Drop kills & reaps the child process cleanly
        }
        let st = self.status().await;
        self.emit("firefox.changed", json!({ "running": false }));
        st
    }

    /// Navigates to `url`, auto-booting Catbot's Firefox if it is installed and stopped.
    pub async fn navigate(
        &self,
        raw_url: &str,
        new_tab: bool,
        actor: Option<&str>,
        auto_open_ui: bool,
    ) -> Result<FirefoxStatus, FirefoxError> {
        let url = normalize_url(raw_url)?;
        // Ensure Firefox is running (auto-boot managed or non-snap system fallback).
        let is_running = {
            let mut g = self.session.lock().await;
            if let Some(ref mut r) = *g {
                matches!(r.child.try_wait(), Ok(None))
            } else {
                false
            }
        };
        if !is_running {
            self.start(Some(&url), true).await?;
            let mut guard = self.session.lock().await;
            if let Some(ref mut run) = *guard {
                run.last_actor = actor.map(str::to_string);
            }
            drop(guard);
            let st = self.status().await;
            self.emit(
                "firefox.changed",
                json!({
                    "running": true,
                    "url": st.url,
                    "title": st.title,
                    "actor": st.last_actor,
                    "auto_open": auto_open_ui
                }),
            );
            return Ok(st);
        }

        let mut guard = self.session.lock().await;
        let run = guard.as_mut().ok_or(FirefoxError::NotRunning)?;
        if new_tab {
            let _ = run.client.new_tab().await?;
        }
        run.client.navigate(&url).await?;
        run.last_actor = actor.map(str::to_string);
        refresh_metadata(run).await;
        if let Ok(png) = run.client.take_screenshot().await {
            run.last_frame = png;
            run.last_frame_at = Instant::now();
            run.frame_seq += 1;
        }
        drop(guard);

        let st = self.status().await;
        self.emit(
            "firefox.changed",
            json!({
                "running": true,
                "url": st.url,
                "title": st.title,
                "actor": st.last_actor,
                "auto_open": auto_open_ui
            }),
        );
        Ok(st)
    }

    pub async fn back(&self, actor: Option<&str>) -> Result<FirefoxStatus, FirefoxError> {
        let mut guard = self.session.lock().await;
        let run = guard.as_mut().ok_or(FirefoxError::NotRunning)?;
        run.client.back().await?;
        run.last_actor = actor.map(str::to_string);
        refresh_metadata(run).await;
        capture_fresh(run).await;
        drop(guard);
        let st = self.status().await;
        self.emit("firefox.changed", json!({ "url": st.url, "title": st.title }));
        Ok(st)
    }

    pub async fn forward(&self) -> Result<FirefoxStatus, FirefoxError> {
        let mut guard = self.session.lock().await;
        let run = guard.as_mut().ok_or(FirefoxError::NotRunning)?;
        run.client.forward().await?;
        run.last_actor = Some("user".into());
        refresh_metadata(run).await;
        capture_fresh(run).await;
        drop(guard);
        let st = self.status().await;
        self.emit("firefox.changed", json!({ "url": st.url, "title": st.title }));
        Ok(st)
    }

    pub async fn reload(&self) -> Result<FirefoxStatus, FirefoxError> {
        let mut guard = self.session.lock().await;
        let run = guard.as_mut().ok_or(FirefoxError::NotRunning)?;
        run.client.reload().await?;
        run.last_actor = Some("user".into());
        refresh_metadata(run).await;
        capture_fresh(run).await;
        drop(guard);
        let st = self.status().await;
        self.emit("firefox.changed", json!({ "url": st.url, "title": st.title }));
        Ok(st)
    }

    pub async fn new_tab(&self, url: Option<&str>) -> Result<FirefoxStatus, FirefoxError> {
        let mut guard = self.session.lock().await;
        let run = guard.as_mut().ok_or(FirefoxError::NotRunning)?;
        let _ = run.client.new_tab().await?;
        if let Some(u) = url
            && !u.trim().is_empty()
        {
            let clean = normalize_url(u)?;
            let _ = run.client.navigate(&clean).await;
        }
        run.last_actor = Some("user".into());
        refresh_metadata(run).await;
        capture_fresh(run).await;
        drop(guard);
        let st = self.status().await;
        self.emit("firefox.changed", json!({ "url": st.url, "title": st.title }));
        Ok(st)
    }

    pub async fn switch_tab(&self, handle: &str) -> Result<FirefoxStatus, FirefoxError> {
        let mut guard = self.session.lock().await;
        let run = guard.as_mut().ok_or(FirefoxError::NotRunning)?;
        run.client.switch_to_window(handle).await?;
        refresh_metadata(run).await;
        capture_fresh(run).await;
        drop(guard);
        let st = self.status().await;
        self.emit("firefox.changed", json!({ "url": st.url, "title": st.title }));
        Ok(st)
    }

    pub async fn close_tab(&self, handle: &str) -> Result<FirefoxStatus, FirefoxError> {
        let mut guard = self.session.lock().await;
        let run = guard.as_mut().ok_or(FirefoxError::NotRunning)?;
        if run.tabs.len() <= 1 {
            // Closing the last tab resets to blank instead of killing Firefox.
            let _ = run.client.navigate("about:blank").await;
        } else {
            let _ = run.client.switch_to_window(handle).await;
            let remaining = run.client.close_window().await?;
            if let Some(first) = remaining.first() {
                let _ = run.client.switch_to_window(first).await;
            }
        }
        refresh_metadata(run).await;
        capture_fresh(run).await;
        drop(guard);
        let st = self.status().await;
        self.emit("firefox.changed", json!({ "url": st.url, "title": st.title }));
        Ok(st)
    }

    pub async fn set_viewport(&self, width: u32, height: u32) -> Result<FirefoxStatus, FirefoxError> {
        let w = width.clamp(360, 2560);
        let h = height.clamp(280, 1800);
        let mut guard = self.session.lock().await;
        let run = guard.as_mut().ok_or(FirefoxError::NotRunning)?;
        if run.viewport_width != w || run.viewport_height != h {
            run.client.set_window_size(w, h).await?;
            run.viewport_width = w;
            run.viewport_height = h;
            capture_fresh(run).await;
        }
        drop(guard);
        Ok(self.status().await)
    }

    pub async fn send_input(
        &self,
        event: InputEvent,
        actor: Option<&str>,
    ) -> Result<FirefoxStatus, FirefoxError> {
        let mut guard = self.session.lock().await;
        let run = guard.as_mut().ok_or(FirefoxError::NotRunning)?;
        match event {
            InputEvent::Click {
                x,
                y,
                button,
                double,
            } => run.client.pointer_click(x, y, button, double).await?,
            InputEvent::Scroll {
                x,
                y,
                delta_x,
                delta_y,
            } => run.client.wheel_scroll(x, y, delta_x, delta_y).await?,
            InputEvent::Key {
                key,
                ctrl,
                alt,
                shift,
            } => run.client.press_key(&key, ctrl, alt, shift).await?,
            InputEvent::Type { text } => run.client.type_text(&text).await?,
        }
        run.last_actor = actor.map(str::to_string);
        // Brief pause so clicks/typing settle before capturing the updated frame.
        sleep(Duration::from_millis(90)).await;
        refresh_metadata(run).await;
        capture_fresh(run).await;
        drop(guard);
        let st = self.status().await;
        self.emit("firefox.changed", json!({ "url": st.url, "title": st.title }));
        Ok(st)
    }

    /// Clicks a DOM element by CSS selector or visible text (used by bot tools).
    pub async fn click_element(
        &self,
        selector_or_text: &str,
        actor: Option<&str>,
    ) -> Result<String, FirefoxError> {
        let mut guard = self.session.lock().await;
        let run = guard.as_mut().ok_or(FirefoxError::NotRunning)?;
        let script = r#"
const query = (arguments[0] || "").trim();
if (!query) return { ok: false, error: "empty query" };
let el = null;
try { el = document.querySelector(query); } catch (e) {}
if (!el) {
  const lower = query.toLowerCase();
  const candidates = Array.from(document.querySelectorAll("a, button, input[type=submit], input[type=button], [role=button], [role=link], label, summary"));
  el = candidates.find(c => ((c.innerText || c.value || c.getAttribute("aria-label") || "").trim().toLowerCase()).includes(lower));
}
if (!el) return { ok: false, error: "No matching element for: " + query };
el.scrollIntoView({ block: "center", inline: "center" });
el.click();
return { ok: true, label: (el.innerText || el.value || el.tagName || "").trim().slice(0, 80) };
"#;
        let res = run
            .client
            .execute_script(script, vec![Value::String(selector_or_text.to_string())])
            .await?;
        run.last_actor = actor.map(str::to_string);
        sleep(Duration::from_millis(160)).await;
        refresh_metadata(run).await;
        capture_fresh(run).await;
        let ok = res.get("ok").and_then(Value::as_bool).unwrap_or(false);
        if ok {
            let label = res
                .get("label")
                .and_then(Value::as_str)
                .unwrap_or(selector_or_text)
                .to_string();
            let url = run.url.clone();
            let title = run.title.clone();
            drop(guard);
            self.emit("firefox.changed", json!({ "url": url, "title": title }));
            Ok(label)
        } else {
            let msg = res
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("element not found")
                .to_string();
            Err(FirefoxError::Driver(MarionetteError::Remote(msg)))
        }
    }

    /// Focuses an optional CSS selector, types text, and optionally presses Enter.
    pub async fn type_into(
        &self,
        text: &str,
        selector: Option<&str>,
        submit: bool,
        actor: Option<&str>,
    ) -> Result<(), FirefoxError> {
        let mut guard = self.session.lock().await;
        let run = guard.as_mut().ok_or(FirefoxError::NotRunning)?;
        if let Some(sel) = selector
            && !sel.trim().is_empty()
        {
            let focus_js = r#"
const q = (arguments[0] || "").trim();
let el = null;
try { el = document.querySelector(q); } catch (e) {}
if (!el) {
  const lower = q.toLowerCase();
  el = Array.from(document.querySelectorAll("input, textarea, [contenteditable=true]"))
    .find(c => ((c.placeholder || c.name || c.getAttribute("aria-label") || "").toLowerCase()).includes(lower));
}
if (!el) return false;
el.scrollIntoView({ block: "center" });
el.focus();
el.click();
return true;
"#;
            let focused = run
                .client
                .execute_script(focus_js, vec![Value::String(sel.to_string())])
                .await?
                .as_bool()
                .unwrap_or(false);
            if !focused {
                return Err(FirefoxError::Driver(MarionetteError::Remote(format!(
                    "Could not find input matching '{sel}'"
                ))));
            }
        }
        run.client.type_text(text).await?;
        if submit {
            run.client.press_key("Enter", false, false, false).await?;
        }
        run.last_actor = actor.map(str::to_string);
        sleep(Duration::from_millis(140)).await;
        refresh_metadata(run).await;
        capture_fresh(run).await;
        let url = run.url.clone();
        let title = run.title.clone();
        drop(guard);
        self.emit("firefox.changed", json!({ "url": url, "title": title }));
        Ok(())
    }

    /// Reads the current page's clean text + visible links for bot consumption.
    pub async fn read_page(&self, max_chars: usize) -> Result<PageSnapshot, FirefoxError> {
        let mut guard = self.session.lock().await;
        let run = guard.as_mut().ok_or(FirefoxError::NotRunning)?;
        refresh_metadata(run).await;
        let limit = max_chars.clamp(500, 24_000);
        let script = r#"
const maxChars = arguments[0] || 6000;
const bodyText = ((document.body && document.body.innerText) || "").replace(/\n{3,}/g, "\n\n").trim();
const links = [];
const seen = new Set();
for (const a of document.querySelectorAll("a[href], button")) {
  if (links.length >= 35) break;
  const rect = a.getBoundingClientRect();
  if (rect.width <= 0 || rect.height <= 0) continue;
  const txt = (a.innerText || a.getAttribute("aria-label") || "").replace(/\s+/g, " ").trim().slice(0, 70);
  if (!txt) continue;
  const href = a.href || "";
  const key = txt + "|" + href;
  if (seen.has(key)) continue;
  seen.add(key);
  links.push({
    text: txt,
    href: href.slice(0, 200),
    x: Math.round(rect.left + rect.width / 2),
    y: Math.round(rect.top + rect.height / 2)
  });
}
return {
  url: location.href,
  title: document.title || "",
  text: bodyText.slice(0, maxChars),
  links,
  scroll_y: Math.round(window.scrollY || 0),
  scroll_height: Math.round((document.documentElement && document.documentElement.scrollHeight) || 0)
};
"#;
        let val = run
            .client
            .execute_script(script, vec![json!(limit)])
            .await?;
        let snap: PageSnapshot = serde_json::from_value(val).unwrap_or(PageSnapshot {
            url: run.url.clone(),
            title: run.title.clone(),
            text: String::new(),
            links: Vec::new(),
            scroll_y: 0,
            scroll_height: 0,
        });
        Ok(snap)
    }

    /// Captures (or returns a very recent cached) PNG frame of the live Firefox viewport.
    pub async fn frame_png(&self, force_fresh: bool) -> Result<(Vec<u8>, u64, String, String), FirefoxError> {
        let mut guard = self.session.lock().await;
        let run = guard.as_mut().ok_or(FirefoxError::NotRunning)?;
        if force_fresh
            || run.last_frame.is_empty()
            || run.last_frame_at.elapsed() >= Duration::from_millis(180)
        {
            if let Ok(png) = run.client.take_screenshot().await {
                run.last_frame = png;
                run.last_frame_at = Instant::now();
                run.frame_seq += 1;
            }
            if let Ok(u) = run.client.current_url().await
                && u != run.url
            {
                run.url = u;
                if let Ok(t) = run.client.title().await {
                    run.title = t;
                }
            }
        }
        Ok((
            run.last_frame.clone(),
            run.frame_seq,
            run.url.clone(),
            run.title.clone(),
        ))
    }

    /// Opens the current URL in a visible native Firefox window (using Catbot's managed Firefox if installed).
    pub async fn popout_current(&self, explicit_url: Option<&str>) -> Result<String, FirefoxError> {
        let url = if let Some(u) = explicit_url.filter(|s| !s.trim().is_empty()) {
            normalize_url(u)?
        } else {
            let guard = self.session.lock().await;
            guard
                .as_ref()
                .map(|r| r.url.clone())
                .filter(|u| !u.is_empty() && u != "about:blank")
                .unwrap_or_else(|| "https://www.mozilla.org".into())
        };

        let bin = find_managed_binary(&self.firefox_root)
            .or_else(|| find_system_binary().map(|(p, _)| p))
            .ok_or(FirefoxError::NotInstalled)?;

        let mut cmd = Command::new(&bin);
        cmd.arg("--new-window")
            .arg(&url)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        hide_window(&mut cmd);
        cmd.spawn()
            .map_err(|e| FirefoxError::Launch(format!("popout failed: {e}")))?;
        Ok(url)
    }
}

async fn capture_fresh(run: &mut RunningBrowser) {
    if let Ok(png) = run.client.take_screenshot().await {
        run.last_frame = png;
        run.last_frame_at = Instant::now();
        run.frame_seq += 1;
    }
}

async fn refresh_metadata(run: &mut RunningBrowser) {
    if let Ok(url) = run.client.current_url().await {
        run.url = url;
    }
    if let Ok(title) = run.client.title().await {
        run.title = title;
    }
    let active = run.client.window_handle().await.ok();
    run.active_tab = active.clone();
    if let Ok(handles) = run.client.window_handles().await {
        let prev = run.tabs.clone();
        run.tabs = handles
            .into_iter()
            .enumerate()
            .map(|(idx, h)| {
                let is_active = active.as_deref() == Some(h.as_str());
                if is_active {
                    TabInfo {
                        handle: h,
                        title: if run.title.is_empty() {
                            format!("Tab {}", idx + 1)
                        } else {
                            run.title.clone()
                        },
                        url: run.url.clone(),
                        active: true,
                    }
                } else if let Some(old) = prev.iter().find(|t| t.handle == h) {
                    TabInfo {
                        handle: h,
                        title: old.title.clone(),
                        url: old.url.clone(),
                        active: false,
                    }
                } else {
                    TabInfo {
                        handle: h,
                        title: format!("Tab {}", idx + 1),
                        url: String::new(),
                        active: false,
                    }
                }
            })
            .collect();
    }
}

/// Normalizes user/bot address bar input into a valid URL (or DuckDuckGo search if plain text).
pub fn normalize_url(raw: &str) -> Result<String, FirefoxError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(FirefoxError::BadUrl("URL cannot be empty".into()));
    }
    if trimmed.eq_ignore_ascii_case("about:blank") {
        return Ok("about:blank".into());
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        return Ok(trimmed.to_string());
    }
    if lower.starts_with("javascript:") || lower.starts_with("file:") || lower.starts_with("chrome:") {
        return Err(FirefoxError::BadUrl(format!(
            "refused unsafe scheme in '{trimmed}'"
        )));
    }
    // Plain host/domain without scheme (e.g., "example.com" or "localhost:3000")
    if !trimmed.contains(char::is_whitespace)
        && (trimmed.contains('.') || lower.starts_with("localhost"))
    {
        let scheme = if lower.starts_with("localhost") || lower.starts_with("127.") {
            "http://"
        } else {
            "https://"
        };
        return Ok(format!("{scheme}{trimmed}"));
    }
    // Treat free-form query text as a DuckDuckGo search.
    let encoded: String = trimmed
        .bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (b as char).to_string()
            }
            b' ' => "+".to_string(),
            other => format!("%{other:02X}"),
        })
        .collect();
    Ok(format!("https://duckduckgo.com/?q={encoded}"))
}

fn pick_free_port() -> std::io::Result<u16> {
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    Ok(listener.local_addr()?.port())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_urls_and_searches() {
        assert_eq!(normalize_url("https://mozilla.org").unwrap(), "https://mozilla.org");
        assert_eq!(normalize_url("github.com/Themastermoo").unwrap(), "https://github.com/Themastermoo");
        assert_eq!(normalize_url("localhost:3000").unwrap(), "http://localhost:3000");
        assert_eq!(
            normalize_url("rust marionette protocol").unwrap(),
            "https://duckduckgo.com/?q=rust+marionette+protocol"
        );
        assert!(normalize_url("file:///etc/passwd").is_err());
        assert!(normalize_url("javascript:alert(1)").is_err());
    }

    #[test]
    fn prepares_isolated_profile_user_js() {
        let dir = std::env::temp_dir().join(format!("catbot-ff-unit-{}", uuid::Uuid::new_v4()));
        managed::prepare_profile(&dir, 49221).unwrap();
        let js = std::fs::read_to_string(dir.join("user.js")).unwrap();
        assert!(js.contains("marionette.port\", 49221"));
        assert!(js.contains("ui.systemUsesDarkTheme"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    #[ignore = "downloads official Mozilla Firefox and boots headless Marionette live"]
    async fn live_managed_firefox_end_to_end() {
        let root = std::env::var("CATBOT_FF_TEST_ROOT")
            .map(PathBuf::from)
            .unwrap_or_else(|_| std::env::temp_dir().join("catbot-ff-e2e"));
        if managed::find_managed_binary(&root).is_none() {
            let meta = managed::install_managed_firefox(&root, |p| {
                if let Some(pct) = p.percent
                    && pct % 25 == 0
                {
                    println!("install: {:?} {}% {}", p.stage, pct, p.message);
                }
            })
            .await
            .expect("install managed firefox");
            println!("installed: {} at {}", meta.version, meta.executable);
        }
        let pane = FirefoxPane::new(root, None);
        let st = pane
            .navigate("https://example.com", false, Some("@moxie"), true)
            .await
            .expect("boot and navigate");
        println!("loaded: title={:?} url={:?} tabs={}", st.title, st.url, st.tabs.len());
        assert!(st.running);
        assert!(st.using_managed);
        assert!(st.url.contains("example.com"));

        let snap = pane.read_page(2000).await.expect("read page");
        println!("page text preview: {:?}", &snap.text.chars().take(140).collect::<String>());
        assert!(snap.title.to_lowercase().contains("example domain"));
        assert!(snap.text.to_lowercase().contains("documentation examples"));

        let (png, seq, _, _) = pane.frame_png(true).await.expect("screenshot");
        println!("captured PNG: {} bytes (seq={})", png.len(), seq);
        assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
        assert!(png.len() > 2000);

        let stopped = pane.stop().await;
        assert!(!stopped.running);
    }
}
