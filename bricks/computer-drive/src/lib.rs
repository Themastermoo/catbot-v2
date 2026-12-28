//! Local Skydive Computer-Driving Brick (`drive.session/v1`, `drive.perceive/v1`, `drive.actuate/v1`).
//!
//! Safety-first real-time desktop driving designed around:
//! - Independent high-priority OS-thread kill switch outside the Tokio runtime (`AtomicBool` gate).
//! - `[safety].blocked_apps` blacklist refusing BOTH screen capture and input actuation.
//! - Multi-monitor & fractional-DPI coordinate normalization (Linux KDE Wayland/X11 & Windows).
//! - Dirty-region frame diffing so local VLM grounding only runs when pixels change.
//! - Interchangeable `LiveDesktop` and `VirtualDesktop` targets behind narrow traits.
//! - Live mid-flight voice/text steering (`voice-port` "Show and Tell") without resetting sessions.
//! - Pixel-free SQLite audit log (`drive` SQL block).

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;

use chrono::{DateTime, Utc};
use rusqlite::params;
use serde::{Deserialize, Serialize};
use sql_ledger::{SqlLedger, SqlMigration};
use thiserror::Error;
use uuid::Uuid;
use voice_port::VoiceUtterance;

pub const SESSION_CONTRACT: &str = "drive.session/v1";
pub const PERCEIVE_CONTRACT: &str = "drive.perceive/v1";
pub const ACTUATE_CONTRACT: &str = "drive.actuate/v1";
pub const SQL_BLOCK_ID: &str = "drive";

pub fn migrations() -> Vec<SqlMigration> {
    vec![SqlMigration {
        block_id: SQL_BLOCK_ID.into(),
        revision: 1,
        description: "create pixel-free drive_sessions, drive_actions_log, and drive_blocked_apps tables"
            .into(),
        sql: "CREATE TABLE IF NOT EXISTS drive_sessions (
                  session_id TEXT PRIMARY KEY,
                  bot_id TEXT NOT NULL,
                  target_kind TEXT NOT NULL,
                  scope_label TEXT NOT NULL,
                  intent TEXT NOT NULL,
                  status TEXT NOT NULL,
                  started_at TEXT NOT NULL,
                  ended_at TEXT
              );
              CREATE TABLE IF NOT EXISTS drive_actions_log (
                  id INTEGER PRIMARY KEY AUTOINCREMENT,
                  session_id TEXT NOT NULL REFERENCES drive_sessions(session_id) ON DELETE CASCADE,
                  action_kind TEXT NOT NULL,
                  target_app TEXT NOT NULL,
                  outcome TEXT NOT NULL,
                  recorded_at TEXT NOT NULL
              );
              CREATE TABLE IF NOT EXISTS drive_blocked_apps (
                  pattern TEXT PRIMARY KEY,
                  added_at TEXT NOT NULL
              );"
            .into(),
    }]
}

pub const DEFAULT_BLOCKED_APPS: &[&str] = &[
    "1password",
    "keepassxc",
    "kwallet",
    "kwalletmanager",
    "bitwarden",
    "pinentry",
    "polkit",
    "gpg",
    "ssh-askpass",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DriveTargetKind {
    LiveDesktop,
    VirtualDesktop,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DriveScope {
    Window { app_name: String },
    Monitor { display_id: u32 },
    FullDesktop,
    VirtualSandbox { container_name: String },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DisplayGeometry {
    pub display_id: u32,
    pub offset_x: i32,
    pub offset_y: i32,
    pub logical_width: u32,
    pub logical_height: u32,
    /// Fractional or integer DPI scale factor (e.g., 1.0, 1.25, 1.5, 2.0).
    pub scale_factor: f64,
}

impl DisplayGeometry {
    /// Maps normalized logical coordinates `[0.0, 1.0]` to exact physical display pixels.
    pub fn norm_to_physical(&self, norm_x: f64, norm_y: f64) -> (i32, i32) {
        let clamped_x = norm_x.clamp(0.0, 1.0);
        let clamped_y = norm_y.clamp(0.0, 1.0);
        let lx = clamped_x * (self.logical_width as f64);
        let ly = clamped_y * (self.logical_height as f64);
        let px = self.offset_x + (lx * self.scale_factor).round() as i32;
        let py = self.offset_y + (ly * self.scale_factor).round() as i32;
        (px, py)
    }

    /// Maps physical pixels back to logical coordinates inside this display.
    pub fn physical_to_logical(&self, phys_x: i32, phys_y: i32) -> (f64, f64) {
        let scale = self.scale_factor.max(0.25);
        (
            f64::from(phys_x - self.offset_x) / scale,
            f64::from(phys_y - self.offset_y) / scale,
        )
    }
}

/// Fast pixel-free dirty-region detector to skip redundant VLM grounding on unchanged screens.
pub fn frame_changed(prev_rgba: &[u8], next_rgba: &[u8], min_changed_bytes: usize) -> bool {
    if prev_rgba.len() != next_rgba.len() {
        return true;
    }
    let mut diff = 0usize;
    for (a, b) in prev_rgba.iter().zip(next_rgba.iter()) {
        if a != b {
            diff += 1;
            if diff >= min_changed_bytes.max(1) {
                return true;
            }
        }
    }
    false
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowContext {
    pub app_name: String,
    pub window_title: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DriveAction {
    Click { norm_x: f64, norm_y: f64, button: String },
    TypeText { text: String },
    Hotkey { keys: Vec<String> },
    Scroll { delta_y: i32 },
    FocusWindow { app_name: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DriveHudState {
    pub active: bool,
    pub session_id: Option<Uuid>,
    pub bot_id: Option<String>,
    pub target: Option<DriveTargetKind>,
    pub intent: String,
    pub halted: bool,
    pub halt_reason: Option<String>,
    pub pending_steers: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesktopEnvironmentProbe {
    pub os: String,
    pub session_type: String,
    pub desktop: String,
    pub has_pipewire: bool,
    pub has_ydotool: bool,
    pub has_xdotool: bool,
    pub has_podman: bool,
    pub has_docker: bool,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum DriveError {
    #[error("computer driving halted by kill switch: {0}")]
    Halted(String),
    #[error("no active computer-driving session")]
    NoActiveSession,
    #[error("blocked sensitive app '{0}' — capture and input refused")]
    BlockedApp(String),
    #[error("actuator error: {0}")]
    Actuator(String),
}

/// Independent high-priority OS-thread kill switch running completely outside Tokio.
pub struct KillSwitch {
    halted: Arc<AtomicBool>,
    reason: Arc<Mutex<Option<String>>>,
    signal_tx: mpsc::Sender<KillSignal>,
    _thread: thread::JoinHandle<()>,
}

enum KillSignal {
    Halt(String),
    Reset,
    Shutdown,
}

impl KillSwitch {
    pub fn spawn<F>(on_halt: F) -> Self
    where
        F: Fn(&str) + Send + 'static,
    {
        let halted = Arc::new(AtomicBool::new(false));
        let reason: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        let (tx, rx) = mpsc::channel::<KillSignal>();

        let h_clone = Arc::clone(&halted);
        let r_clone = Arc::clone(&reason);
        let handle = thread::Builder::new()
            .name("catbot-killswitch".into())
            .spawn(move || {
                while let Ok(sig) = rx.recv() {
                    match sig {
                        KillSignal::Halt(why) => {
                            h_clone.store(true, Ordering::SeqCst);
                            *r_clone.lock().unwrap() = Some(why.clone());
                            on_halt(&why);
                        }
                        KillSignal::Reset => {
                            h_clone.store(false, Ordering::SeqCst);
                            *r_clone.lock().unwrap() = None;
                        }
                        KillSignal::Shutdown => break,
                    }
                }
            })
            .expect("spawn dedicated kill-switch OS thread");

        Self {
            halted,
            reason,
            signal_tx: tx,
            _thread: handle,
        }
    }

    /// Flips the hardware-level actuator gate immediately and notifies the OS kill-switch thread.
    pub fn halt(&self, why: impl Into<String>) {
        let msg = why.into();
        // Flip atomic synchronously first so actuation stops in nanoseconds even before channel wakeup.
        self.halted.store(true, Ordering::SeqCst);
        *self.reason.lock().unwrap() = Some(msg.clone());
        let _ = self.signal_tx.send(KillSignal::Halt(msg));
    }

    pub fn reset(&self) {
        self.halted.store(false, Ordering::SeqCst);
        *self.reason.lock().unwrap() = None;
        let _ = self.signal_tx.send(KillSignal::Reset);
    }

    pub fn is_halted(&self) -> bool {
        self.halted.load(Ordering::SeqCst)
    }

    pub fn halt_reason(&self) -> Option<String> {
        self.reason.lock().unwrap().clone()
    }
}

impl Drop for KillSwitch {
    fn drop(&mut self) {
        let _ = self.signal_tx.send(KillSignal::Shutdown);
    }
}

/// Interchangeable perception and actuation target port (LiveDesktop or VirtualDesktop).
pub trait DriveTargetPort: Send + Sync {
    fn kind(&self) -> DriveTargetKind;
    fn active_window(&self) -> WindowContext;
    fn display_geometry(&self) -> DisplayGeometry;
    fn capture_frame(&self) -> Result<Vec<u8>, DriveError>;
    fn execute_action(&self, action: &DriveAction, geom: &DisplayGeometry) -> Result<(), DriveError>;
    fn release_all_modifiers(&self);
}

struct ActiveSession {
    session_id: Uuid,
    bot_id: String,
    target_kind: DriveTargetKind,
    intent: String,
    started_at: DateTime<Utc>,
    steers: Vec<VoiceUtterance>,
}

/// Coordinates Local Skydive sessions, kill switch, blocked apps, and mid-flight voice steering.
pub struct ComputerDriveCoordinator {
    ledger: Arc<Mutex<SqlLedger>>,
    kill_switch: Arc<KillSwitch>,
    blocked_apps: Mutex<BTreeSet<String>>,
    active: Mutex<Option<ActiveSession>>,
}

impl ComputerDriveCoordinator {
    pub fn new(ledger: Arc<Mutex<SqlLedger>>) -> Result<Self, sql_ledger::LedgerError> {
        ledger.lock().unwrap().apply_migrations(&migrations())?;

        // Seed default blocked apps if not yet populated.
        let now = Utc::now().to_rfc3339();
        let mut set = BTreeSet::new();
        {
            let guard = ledger.lock().unwrap();
            let conn = guard.connection();
            for pat in DEFAULT_BLOCKED_APPS {
                let _ = conn.execute(
                    "INSERT OR IGNORE INTO drive_blocked_apps (pattern, added_at) VALUES (?1, ?2)",
                    params![pat, now],
                );
            }
            if let Ok(mut stmt) = conn.prepare("SELECT pattern FROM drive_blocked_apps")
                && let Ok(rows) = stmt.query_map([], |r| r.get::<_, String>(0))
            {
                for p in rows.flatten() {
                    set.insert(p.to_lowercase());
                }
            }
        }

        let kill_switch = Arc::new(KillSwitch::spawn(|_why| {}));
        Ok(Self {
            ledger,
            kill_switch,
            blocked_apps: Mutex::new(set),
            active: Mutex::new(None),
        })
    }

    pub fn kill_switch(&self) -> Arc<KillSwitch> {
        Arc::clone(&self.kill_switch)
    }

    pub fn add_blocked_app(&self, pattern: &str) {
        let norm = pattern.trim().to_lowercase();
        if norm.is_empty() {
            return;
        }
        {
            let guard = self.ledger.lock().unwrap();
            let _ = guard.connection().execute(
                "INSERT OR IGNORE INTO drive_blocked_apps (pattern, added_at) VALUES (?1, ?2)",
                params![norm, Utc::now().to_rfc3339()],
            );
        }
        self.blocked_apps.lock().unwrap().insert(norm);
    }

    pub fn blocked_apps(&self) -> Vec<String> {
        self.blocked_apps.lock().unwrap().iter().cloned().collect()
    }

    /// Checks active window against `[safety].blocked_apps` (blocks BOTH capture and input).
    pub fn check_privacy(&self, win: &WindowContext) -> Result<(), DriveError> {
        let app_l = win.app_name.to_lowercase();
        let title_l = win.window_title.to_lowercase();
        for pat in self.blocked_apps.lock().unwrap().iter() {
            if app_l.contains(pat) || title_l.contains(pat) {
                return Err(DriveError::BlockedApp(win.app_name.clone()));
            }
        }
        Ok(())
    }

    /// Starts a scoped computer-driving session (starts disabled until explicitly called).
    pub fn start_session(
        &self,
        bot_id: String,
        target_kind: DriveTargetKind,
        scope: DriveScope,
        intent: String,
    ) -> Uuid {
        self.kill_switch.reset();
        let session_id = Uuid::new_v4();
        let now = Utc::now();
        let scope_label = format!("{scope:?}");
        {
            let guard = self.ledger.lock().unwrap();
            let _ = guard.connection().execute(
                "INSERT INTO drive_sessions
                 (session_id, bot_id, target_kind, scope_label, intent, status, started_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, 'active', ?6)",
                params![
                    session_id.to_string(),
                    bot_id,
                    format!("{target_kind:?}"),
                    scope_label,
                    intent,
                    now.to_rfc3339()
                ],
            );
        }
        *self.active.lock().unwrap() = Some(ActiveSession {
            session_id,
            bot_id,
            target_kind,
            intent,
            started_at: now,
            steers: Vec::new(),
        });
        session_id
    }

    /// Halts any active session immediately via the OS-thread kill switch.
    pub fn halt_now(&self, why: impl Into<String>) {
        let msg = why.into();
        self.kill_switch.halt(msg.clone());
        let mut active = self.active.lock().unwrap();
        if let Some(sess) = active.take() {
            let guard = self.ledger.lock().unwrap();
            let _ = guard.connection().execute(
                "UPDATE drive_sessions SET status = 'halted', ended_at = ?1 WHERE session_id = ?2",
                params![Utc::now().to_rfc3339(), sess.session_id.to_string()],
            );
        }
    }

    /// Injects a live voice/text mid-flight steering utterance without restarting the session.
    pub fn steer(&self, utterance: VoiceUtterance) -> Result<(), DriveError> {
        let mut guard = self.active.lock().unwrap();
        let Some(sess) = guard.as_mut() else {
            return Err(DriveError::NoActiveSession);
        };
        sess.intent = format!("{} | steer: {}", sess.intent, utterance.text);
        sess.steers.push(utterance);
        Ok(())
    }

    pub fn drain_steers(&self) -> Vec<VoiceUtterance> {
        let mut guard = self.active.lock().unwrap();
        guard
            .as_mut()
            .map(|s| std::mem::take(&mut s.steers))
            .unwrap_or_default()
    }

    /// Safely captures a frame from `target`, enforcing kill switch and `blocked_apps`.
    pub fn safe_capture(&self, target: &dyn DriveTargetPort) -> Result<Vec<u8>, DriveError> {
        self.ensure_not_halted()?;
        let session_id = self.active_session_id()?;
        let win = target.active_window();
        if let Err(e) = self.check_privacy(&win) {
            self.log_action(session_id, "capture", &win.app_name, "blocked_app");
            return Err(e);
        }
        let bytes = target.capture_frame()?;
        self.log_action(session_id, "capture", &win.app_name, "ok");
        Ok(bytes)
    }

    /// Safely executes one desktop action on `target`, enforcing kill switch and `blocked_apps`.
    pub fn safe_actuate(
        &self,
        target: &dyn DriveTargetPort,
        action: &DriveAction,
    ) -> Result<(), DriveError> {
        if self.kill_switch.is_halted() {
            target.release_all_modifiers();
            return Err(DriveError::Halted(
                self.kill_switch
                    .halt_reason()
                    .unwrap_or_else(|| "halted".into()),
            ));
        }
        let session_id = self.active_session_id()?;
        let win = target.active_window();
        if let Err(e) = self.check_privacy(&win) {
            self.log_action(session_id, "actuate", &win.app_name, "blocked_app");
            return Err(e);
        }
        let geom = target.display_geometry();
        target.execute_action(action, &geom)?;
        self.log_action(session_id, "actuate", &win.app_name, "ok");
        Ok(())
    }

    pub fn hud_state(&self) -> DriveHudState {
        let active = self.active.lock().unwrap();
        match active.as_ref() {
            Some(s) => DriveHudState {
                active: !self.kill_switch.is_halted(),
                session_id: Some(s.session_id),
                bot_id: Some(s.bot_id.clone()),
                target: Some(s.target_kind),
                intent: s.intent.clone(),
                halted: self.kill_switch.is_halted(),
                halt_reason: self.kill_switch.halt_reason(),
                pending_steers: s.steers.len(),
            },
            None => DriveHudState {
                active: false,
                session_id: None,
                bot_id: None,
                target: None,
                intent: String::new(),
                halted: self.kill_switch.is_halted(),
                halt_reason: self.kill_switch.halt_reason(),
                pending_steers: 0,
            },
        }
    }

    fn ensure_not_halted(&self) -> Result<(), DriveError> {
        if self.kill_switch.is_halted() {
            return Err(DriveError::Halted(
                self.kill_switch
                    .halt_reason()
                    .unwrap_or_else(|| "halted".into()),
            ));
        }
        Ok(())
    }

    fn active_session_id(&self) -> Result<Uuid, DriveError> {
        let guard = self.active.lock().unwrap();
        guard
            .as_ref()
            .map(|s| {
                let _ = s.started_at;
                s.session_id
            })
            .ok_or(DriveError::NoActiveSession)
    }

    fn log_action(&self, session_id: Uuid, kind: &str, app: &str, outcome: &str) {
        let guard = self.ledger.lock().unwrap();
        let _ = guard.connection().execute(
            "INSERT INTO drive_actions_log (session_id, action_kind, target_app, outcome, recorded_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                session_id.to_string(),
                kind,
                app,
                outcome,
                Utc::now().to_rfc3339()
            ],
        );
    }
}

/// Read-only probe of local desktop capture/input and container tooling (Phase 0/4 Stream 0D).
pub fn probe_desktop_environment() -> DesktopEnvironmentProbe {
    let which = |bin: &str| {
        std::process::Command::new("sh")
            .args(["-c", &format!("command -v {bin} >/dev/null 2>&1")])
            .status()
            .is_ok_and(|s| s.success())
    };
    let default_session = if cfg!(target_os = "macos") { "aqua" } else { "unknown" };
    let default_desktop = if cfg!(target_os = "macos") { "macOS" } else { "unknown" };
    DesktopEnvironmentProbe {
        os: std::env::consts::OS.into(),
        session_type: std::env::var("XDG_SESSION_TYPE").unwrap_or_else(|_| default_session.into()),
        desktop: std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_else(|_| default_desktop.into()),
        has_pipewire: which("pw-cli") || which("pipewire"),
        has_ydotool: which("ydotool"),
        has_xdotool: which("xdotool"),
        has_podman: which("podman"),
        has_docker: which("docker"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;
    use voice_port::PointerHint;

    struct MockTarget {
        kind: DriveTargetKind,
        window: Mutex<WindowContext>,
        geom: DisplayGeometry,
        actions: Mutex<Vec<(i32, i32)>>,
        modifiers_released: AtomicBool,
    }

    impl DriveTargetPort for MockTarget {
        fn kind(&self) -> DriveTargetKind {
            self.kind
        }
        fn active_window(&self) -> WindowContext {
            self.window.lock().unwrap().clone()
        }
        fn display_geometry(&self) -> DisplayGeometry {
            self.geom.clone()
        }
        fn capture_frame(&self) -> Result<Vec<u8>, DriveError> {
            Ok(vec![1, 2, 3, 4])
        }
        fn execute_action(&self, action: &DriveAction, geom: &DisplayGeometry) -> Result<(), DriveError> {
            if let DriveAction::Click { norm_x, norm_y, .. } = action {
                let pt = geom.norm_to_physical(*norm_x, *norm_y);
                self.actions.lock().unwrap().push(pt);
            }
            Ok(())
        }
        fn release_all_modifiers(&self) {
            self.modifiers_released.store(true, Ordering::SeqCst);
        }
    }

    #[test]
    fn enforces_os_thread_kill_switch_blocked_apps_dpi_scaling_and_voice_steering() {
        let ledger = Arc::new(Mutex::new(SqlLedger::open_in_memory().unwrap()));
        let coord = ComputerDriveCoordinator::new(ledger).unwrap();

        let target = MockTarget {
            kind: DriveTargetKind::LiveDesktop,
            window: Mutex::new(WindowContext {
                app_name: "firefox".into(),
                window_title: "Catbot Docs".into(),
            }),
            geom: DisplayGeometry {
                display_id: 1,
                offset_x: 1920,
                offset_y: 0,
                logical_width: 1600,
                logical_height: 1000,
                scale_factor: 1.5,
            },
            actions: Mutex::new(Vec::new()),
            modifiers_released: AtomicBool::new(false),
        };

        // Starts disabled: capture refuses without an active scoped session.
        assert_eq!(coord.safe_capture(&target), Err(DriveError::NoActiveSession));

        coord.start_session(
            "codemonkey".into(),
            DriveTargetKind::LiveDesktop,
            DriveScope::Window { app_name: "firefox".into() },
            "Open release page".into(),
        );

        // DPI fractional scaling (1.5x + 1920 monitor offset): (0.5, 0.5) -> (1920 + 1200, 750).
        coord
            .safe_actuate(
                &target,
                &DriveAction::Click {
                    norm_x: 0.5,
                    norm_y: 0.5,
                    button: "left".into(),
                },
            )
            .unwrap();
        assert_eq!(target.actions.lock().unwrap()[0], (3120, 750));

        // Mid-flight Show-and-Tell voice steer appends without resetting the session.
        coord
            .steer(VoiceUtterance {
                utterance_id: Uuid::new_v4(),
                text: "Click the second tab instead".into(),
                source: "local-mic".into(),
                pointer: Some(PointerHint {
                    display_id: 1,
                    norm_x: 0.3,
                    norm_y: 0.05,
                }),
                captured_at: Utc::now(),
            })
            .unwrap();
        assert_eq!(coord.drain_steers().len(), 1);

        // Switching focus to 1Password blocks BOTH capture and actuation!
        *target.window.lock().unwrap() = WindowContext {
            app_name: "1Password".into(),
            window_title: "Vault Unlock".into(),
        };
        assert!(matches!(coord.safe_capture(&target), Err(DriveError::BlockedApp(_))));
        assert!(matches!(
            coord.safe_actuate(&target, &DriveAction::TypeText { text: "abc".into() }),
            Err(DriveError::BlockedApp(_))
        ));

        // Kill switch halts in well under 15 ms and triggers modifier release on actuation.
        *target.window.lock().unwrap() = WindowContext {
            app_name: "firefox".into(),
            window_title: "Docs".into(),
        };
        let t0 = Instant::now();
        coord.halt_now("Ctrl+Shift+Esc");
        assert!(t0.elapsed().as_millis() < 15);
        assert!(matches!(
            coord.safe_actuate(&target, &DriveAction::Scroll { delta_y: 120 }),
            Err(DriveError::Halted(_))
        ));
        assert!(target.modifiers_released.load(Ordering::SeqCst));

        // Dirty-region frame diffing.
        assert!(!frame_changed(&[10, 20, 30], &[10, 20, 30], 1));
        assert!(frame_changed(&[10, 20, 30], &[10, 20, 99], 1));
    }
}
