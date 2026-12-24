//! `KdeWaylandLiveTarget` (`DriveTargetKind::LiveDesktop`) — read-only KDE Plasma Wayland target.
//!
//! Probes multi-monitor geometry and fractional DPI scaling via `kscreen-doctor -j`
//! (with `kscreen-doctor -o` ANSI-stripped fallback), reads window metadata via
//! `qdbus6`/`qdbus` (`org.kde.KWin.getWindowInfo`, never the interactive
//! `queryWindowInfo` crosshair), and captures frames non-interactively with
//! `spectacle -b -n -o <temp.png>`.
//!
//! Input actuation is intentionally disabled (returns [`DriveError::Actuator`]);
//! use [`crate::DockerVirtualDesktopTarget`] for actuated driving. Always route
//! calls through `ComputerDriveCoordinator` so `blocked_apps` and `KillSwitch`
//! are enforced.

use std::io;
use std::sync::{Arc, Mutex};

use computer_drive::{
    DisplayGeometry, DriveAction, DriveError, DriveTargetKind, DriveTargetPort, WindowContext,
};
use serde::Deserialize;

use crate::command::{CommandRunner, SystemCommandRunner};

/// Default geometry returned only if `kscreen-doctor` is unavailable.
pub fn default_display_geometry() -> DisplayGeometry {
    DisplayGeometry {
        display_id: 0,
        offset_x: 0,
        offset_y: 0,
        logical_width: 1920,
        logical_height: 1080,
        scale_factor: 1.0,
    }
}

/// Strips ANSI CSI escape sequences (e.g. `\x1b[01;32m`) emitted by `kscreen-doctor -o`.
pub fn strip_ansi_codes(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' && chars.peek() == Some(&'[') {
            chars.next();
            for seq in chars.by_ref() {
                if ('@'..='~').contains(&seq) {
                    break;
                }
            }
        } else {
            out.push(c);
        }
    }
    out
}

#[derive(Debug, Deserialize)]
struct KScreenOutputJson {
    outputs: Vec<KScreenMonitorJson>,
}

#[derive(Debug, Deserialize)]
struct KScreenMonitorJson {
    id: u32,
    #[serde(default)]
    enabled: bool,
    #[serde(default)]
    connected: bool,
    pos: Option<KScreenPos>,
    size: Option<KScreenSize>,
    #[serde(default = "default_scale")]
    scale: f64,
}

#[derive(Debug, Deserialize)]
struct KScreenPos {
    x: i32,
    y: i32,
}

#[derive(Debug, Deserialize)]
struct KScreenSize {
    width: u32,
    height: u32,
}

fn default_scale() -> f64 {
    1.0
}

fn safe_scale(raw: f64) -> f64 {
    if raw.is_finite() && raw > 0.0 {
        raw
    } else {
        1.0
    }
}

/// Parses `kscreen-doctor -j` JSON into enabled+connected [`DisplayGeometry`] entries.
///
/// In `kscreen-doctor -j`, `size` is the active mode's physical pixel dimensions
/// while `pos` is the monitor's offset in desktop coordinates. Dividing `size` by
/// `scale` yields logical dimensions so `DisplayGeometry::norm_to_physical` maps
/// normalized `[0.0, 1.0]` coordinates back to exact physical pixels.
pub fn parse_kscreen_doctor_json(json: &str) -> Result<Vec<DisplayGeometry>, DriveError> {
    let parsed: KScreenOutputJson = serde_json::from_str(json)
        .map_err(|e| DriveError::Actuator(format!("failed to parse kscreen-doctor JSON: {e}")))?;
    let mut displays = Vec::new();
    for out in parsed.outputs {
        if !out.enabled || !out.connected {
            continue;
        }
        let Some(size) = out.size else {
            continue;
        };
        let scale = safe_scale(out.scale);
        let pos = out.pos.unwrap_or(KScreenPos { x: 0, y: 0 });
        displays.push(DisplayGeometry {
            display_id: out.id,
            offset_x: pos.x,
            offset_y: pos.y,
            logical_width: (f64::from(size.width) / scale).round() as u32,
            logical_height: (f64::from(size.height) / scale).round() as u32,
            scale_factor: scale,
        });
    }
    Ok(displays)
}

/// Parses `kscreen-doctor -o` human-readable output (with ANSI colors stripped).
///
/// In `kscreen-doctor -o`, `Geometry: x,y WxH` already reports logical size `WxH`
/// alongside the fractional `Scale:` factor.
pub fn parse_kscreen_doctor_text(raw: &str) -> Vec<DisplayGeometry> {
    let clean = strip_ansi_codes(raw);
    struct Pending {
        id: u32,
        enabled: bool,
        connected: bool,
        geom: Option<(i32, i32, u32, u32)>,
        scale: f64,
    }
    let flush = |cur: Option<Pending>, out: &mut Vec<DisplayGeometry>| {
        if let Some(p) = cur
            && p.enabled
            && p.connected
            && let Some((ox, oy, lw, lh)) = p.geom
        {
            out.push(DisplayGeometry {
                display_id: p.id,
                offset_x: ox,
                offset_y: oy,
                logical_width: lw,
                logical_height: lh,
                scale_factor: safe_scale(p.scale),
            });
        }
    };

    let mut displays = Vec::new();
    let mut current: Option<Pending> = None;
    for line in clean.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("Output:") {
            flush(current.take(), &mut displays);
            if let Some(id) = rest.split_whitespace().next().and_then(|s| s.parse().ok()) {
                current = Some(Pending {
                    id,
                    enabled: false,
                    connected: false,
                    geom: None,
                    scale: 1.0,
                });
            }
            continue;
        }
        let Some(p) = current.as_mut() else {
            continue;
        };
        if trimmed == "enabled" {
            p.enabled = true;
        } else if trimmed == "connected" {
            p.connected = true;
        } else if let Some(rest) = trimmed.strip_prefix("Geometry:") {
            p.geom = parse_geometry_field(rest);
        } else if let Some(rest) = trimmed.strip_prefix("Scale:")
            && let Ok(s) = rest.trim().parse::<f64>()
        {
            p.scale = s;
        }
    }
    flush(current, &mut displays);
    displays
}

fn parse_geometry_field(raw: &str) -> Option<(i32, i32, u32, u32)> {
    let mut parts = raw.split_whitespace();
    let (ox, oy) = parts.next()?.split_once(',')?;
    let (w, h) = parts.next()?.split_once('x')?;
    Some((
        ox.parse().ok()?,
        oy.parse().ok()?,
        w.parse().ok()?,
        h.parse().ok()?,
    ))
}

/// Parses `qdbus6 org.kde.KWin /KWin org.kde.KWin.getWindowInfo <uuid>` output into [`WindowContext`].
pub fn parse_kwin_window_info(output: &str) -> Option<WindowContext> {
    let mut caption = None;
    let mut resource_name = None;
    let mut resource_class = None;
    let mut desktop_file = None;

    for line in output.lines() {
        let Some((k, v)) = line.split_once(':') else {
            continue;
        };
        let key = k.trim();
        let val = v.trim();
        if val.is_empty() {
            continue;
        }
        match key {
            "caption" => caption = Some(val.to_string()),
            "resourceName" => resource_name = Some(val.to_string()),
            "resourceClass" => resource_class = Some(val.to_string()),
            "desktopFile" => desktop_file = Some(val.to_string()),
            _ => {}
        }
    }

    let app_name = resource_name
        .or(resource_class)
        .or(desktop_file)?;
    Some(WindowContext {
        app_name,
        window_title: caption.unwrap_or_default(),
    })
}

/// Parses window UUIDs (e.g. `"{c3ca4f6a-...}"`) from `qdbus6 --literal /WindowsRunner Match`.
pub fn parse_kwin_runner_window_uuids(output: &str) -> Vec<String> {
    let mut uuids = Vec::new();
    let mut rest = output;
    while let Some(start) = rest.find('{') {
        let after = &rest[start..];
        let Some(end) = after.find('}') else {
            break;
        };
        let candidate = &after[..=end];
        // Match standard hyphenated UUID inside braces: 38 chars total.
        if candidate.len() == 38
            && candidate[1..37]
                .chars()
                .all(|c| c.is_ascii_hexdigit() || c == '-')
            && !uuids.iter().any(|u| u == candidate)
        {
            uuids.push(candidate.to_string());
        }
        rest = &after[end + 1..];
    }
    uuids
}

/// Read-only KDE Plasma Wayland live desktop target.
pub struct KdeWaylandLiveTarget {
    runner: Arc<dyn CommandRunner>,
    selected_display_id: Option<u32>,
    window_uuid: Mutex<Option<String>>,
    fallback_window: WindowContext,
    fallback_geometry: DisplayGeometry,
}

impl Default for KdeWaylandLiveTarget {
    fn default() -> Self {
        Self::new()
    }
}

impl KdeWaylandLiveTarget {
    pub fn new() -> Self {
        Self::with_runner(Arc::new(SystemCommandRunner::default()))
    }

    pub fn with_runner(runner: Arc<dyn CommandRunner>) -> Self {
        Self {
            runner,
            selected_display_id: None,
            window_uuid: Mutex::new(None),
            fallback_window: WindowContext {
                app_name: "unknown".into(),
                window_title: String::new(),
            },
            fallback_geometry: default_display_geometry(),
        }
    }

    /// Selects a specific `kscreen-doctor` output ID for [`DriveTargetPort::display_geometry`].
    pub fn with_display_id(mut self, display_id: u32) -> Self {
        self.selected_display_id = Some(display_id);
        self
    }

    /// Sets the KWin window UUID queried via `qdbus6 org.kde.KWin /KWin getWindowInfo`.
    pub fn with_window_uuid(self, uuid: impl Into<String>) -> Self {
        *self.window_uuid.lock().unwrap() = Some(uuid.into());
        self
    }

    pub fn set_window_uuid(&self, uuid: Option<String>) {
        *self.window_uuid.lock().unwrap() = uuid;
    }

    /// Overrides the fallback `WindowContext` returned when KWin DBus is unavailable.
    pub fn with_fallback_window(mut self, ctx: WindowContext) -> Self {
        self.fallback_window = ctx;
        self
    }

    /// Probes all enabled, connected monitors via `kscreen-doctor -j` (fallback `-o`).
    pub fn display_geometries(&self) -> Result<Vec<DisplayGeometry>, DriveError> {
        match self.runner.run("kscreen-doctor", &["-j".into()]) {
            Ok(out) if out.success() => {
                let text = out.stdout_text();
                if let Ok(displays) = parse_kscreen_doctor_json(&text)
                    && !displays.is_empty()
                {
                    return Ok(displays);
                }
            }
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                return Err(DriveError::Actuator(
                    "kscreen-doctor not found in PATH".into(),
                ));
            }
            Err(e) => {
                return Err(DriveError::Actuator(format!(
                    "failed to invoke kscreen-doctor: {e}"
                )));
            }
        }

        let out = self
            .runner
            .run("kscreen-doctor", &["-o".into()])
            .map_err(|e| DriveError::Actuator(format!("kscreen-doctor -o failed: {e}")))?;
        if !out.success() {
            return Err(DriveError::Actuator(format!(
                "kscreen-doctor -o failed: {}",
                out.failure_summary()
            )));
        }
        let displays = parse_kscreen_doctor_text(&out.stdout_text());
        if displays.is_empty() {
            return Err(DriveError::Actuator(
                "kscreen-doctor reported no enabled connected displays".into(),
            ));
        }
        Ok(displays)
    }

    /// Runs `qdbus6` (falling back to `qdbus` if `qdbus6` is absent).
    fn run_qdbus(&self, args: &[String]) -> Result<crate::command::CommandOutput, DriveError> {
        match self.runner.run("qdbus6", args) {
            Ok(out) => Ok(out),
            Err(e) if e.kind() == io::ErrorKind::NotFound => self
                .runner
                .run("qdbus", args)
                .map_err(|e2| DriveError::Actuator(format!("neither qdbus6 nor qdbus available: {e2}"))),
            Err(e) => Err(DriveError::Actuator(format!("qdbus6 failed: {e}"))),
        }
    }

    /// Read-only KWin metadata lookup for a specific window UUID.
    pub fn window_info(&self, uuid: &str) -> Result<WindowContext, DriveError> {
        let out = self.run_qdbus(&[
            "org.kde.KWin".into(),
            "/KWin".into(),
            "org.kde.KWin.getWindowInfo".into(),
            uuid.into(),
        ])?;
        if !out.success() {
            return Err(DriveError::Actuator(format!(
                "KWin getWindowInfo failed: {}",
                out.failure_summary()
            )));
        }
        parse_kwin_window_info(&out.stdout_text()).ok_or_else(|| {
            DriveError::Actuator("KWin getWindowInfo returned unparseable metadata".into())
        })
    }

    /// Read-only lookup of the active output name via `org.kde.KWin.activeOutputName`.
    pub fn active_output_name(&self) -> Result<String, DriveError> {
        let out = self.run_qdbus(&[
            "org.kde.KWin".into(),
            "/KWin".into(),
            "org.kde.KWin.activeOutputName".into(),
        ])?;
        if !out.success() {
            return Err(DriveError::Actuator(format!(
                "KWin activeOutputName failed: {}",
                out.failure_summary()
            )));
        }
        let name = out.stdout_text().trim().to_string();
        if name.is_empty() {
            return Err(DriveError::Actuator(
                "KWin activeOutputName returned empty string".into(),
            ));
        }
        Ok(name)
    }

    /// Searches matching window UUIDs via `/WindowsRunner` (read-only).
    pub fn find_window_uuids(&self, query: &str) -> Result<Vec<String>, DriveError> {
        let out = self.run_qdbus(&[
            "--literal".into(),
            "org.kde.KWin".into(),
            "/WindowsRunner".into(),
            "org.kde.krunner1.Match".into(),
            query.into(),
        ])?;
        if !out.success() {
            return Err(DriveError::Actuator(format!(
                "KWin WindowsRunner Match failed: {}",
                out.failure_summary()
            )));
        }
        Ok(parse_kwin_runner_window_uuids(&out.stdout_text()))
    }
}

impl DriveTargetPort for KdeWaylandLiveTarget {
    fn kind(&self) -> DriveTargetKind {
        DriveTargetKind::LiveDesktop
    }

    fn active_window(&self) -> WindowContext {
        let uuid = self.window_uuid.lock().unwrap().clone();
        if let Some(id) = uuid
            && let Ok(ctx) = self.window_info(&id)
        {
            return ctx;
        }
        self.fallback_window.clone()
    }

    fn display_geometry(&self) -> DisplayGeometry {
        let Ok(displays) = self.display_geometries() else {
            return self.fallback_geometry.clone();
        };
        if let Some(want) = self.selected_display_id
            && let Some(found) = displays.iter().find(|d| d.display_id == want)
        {
            return found.clone();
        }
        displays
            .into_iter()
            .min_by_key(|d| (d.offset_x, d.offset_y, d.display_id))
            .unwrap_or_else(|| self.fallback_geometry.clone())
    }

    fn capture_frame(&self) -> Result<Vec<u8>, DriveError> {
        let tmp = tempfile::Builder::new()
            .prefix("catbot-kde-frame-")
            .suffix(".png")
            .tempfile()
            .map_err(|e| DriveError::Actuator(format!("failed to create capture temp file: {e}")))?;
        let path_str = tmp
            .path()
            .to_str()
            .ok_or_else(|| DriveError::Actuator("temp capture path is not valid UTF-8".into()))?
            .to_string();

        let out = self
            .runner
            .run(
                "spectacle",
                &["-b".into(), "-n".into(), "-o".into(), path_str],
            )
            .map_err(|e| {
                if e.kind() == io::ErrorKind::NotFound {
                    DriveError::Actuator("spectacle not found in PATH".into())
                } else {
                    DriveError::Actuator(format!("failed to run spectacle: {e}"))
                }
            })?;
        if !out.success() {
            return Err(DriveError::Actuator(format!(
                "spectacle capture failed: {}",
                out.failure_summary()
            )));
        }
        let bytes = std::fs::read(tmp.path())
            .map_err(|e| DriveError::Actuator(format!("failed to read spectacle capture: {e}")))?;
        if bytes.is_empty() {
            return Err(DriveError::Actuator(
                "spectacle produced an empty capture file (check Wayland portal permissions)"
                    .into(),
            ));
        }
        Ok(bytes)
    }

    fn execute_action(
        &self,
        _action: &DriveAction,
        _geom: &DisplayGeometry,
    ) -> Result<(), DriveError> {
        Err(DriveError::Actuator(
            "KdeWaylandLiveTarget is read-only; live Wayland input actuation is disabled"
                .into(),
        ))
    }

    fn release_all_modifiers(&self) {}
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::command::{CommandOutput, MockCommandRunner};

    #[test]
    fn parses_kscreen_doctor_json_with_multi_monitor_and_fractional_scales() {
        let json = r#"{
          "outputs": [
            {
              "id": 1,
              "enabled": true,
              "connected": true,
              "pos": { "x": 0, "y": 0 },
              "size": { "width": 2560, "height": 1440 },
              "scale": 1.25
            },
            {
              "id": 2,
              "enabled": true,
              "connected": true,
              "pos": { "x": 2048, "y": 0 },
              "size": { "width": 3840, "height": 2160 },
              "scale": 1.5
            },
            {
              "id": 3,
              "enabled": false,
              "connected": true,
              "pos": { "x": 0, "y": 1440 },
              "size": { "width": 1920, "height": 1080 },
              "scale": 1.0
            },
            {
              "id": 4,
              "enabled": true,
              "connected": false,
              "pos": { "x": 0, "y": 0 },
              "size": { "width": 1920, "height": 1080 },
              "scale": 1.0
            }
          ]
        }"#;

        let displays = parse_kscreen_doctor_json(json).unwrap();
        assert_eq!(displays.len(), 2);

        let d1 = &displays[0];
        assert_eq!(d1.display_id, 1);
        assert_eq!((d1.offset_x, d1.offset_y), (0, 0));
        assert_eq!((d1.logical_width, d1.logical_height), (2048, 1152));
        assert_eq!(d1.scale_factor, 1.25);
        assert_eq!(d1.norm_to_physical(0.5, 0.5), (1280, 720));

        let d2 = &displays[1];
        assert_eq!(d2.display_id, 2);
        assert_eq!((d2.offset_x, d2.offset_y), (2048, 0));
        assert_eq!((d2.logical_width, d2.logical_height), (2560, 1440));
        assert_eq!(d2.scale_factor, 1.5);
        assert_eq!(d2.norm_to_physical(0.5, 0.5), (2048 + 1920, 1080));
        assert_eq!(d2.norm_to_physical(1.0, 1.0), (2048 + 3840, 2160));
    }

    #[test]
    fn parses_kscreen_doctor_text_with_ansi_codes_and_fractional_scale() {
        let raw = "\x1b[01;32mOutput: \x1b[0;0m1 DP-5 066a6089\n\
                   \t\x1b[01;32menabled\x1b[0;0m\n\
                   \t\x1b[01;32mconnected\x1b[0;0m\n\
                   \tGeometry: 1920,0 1600x900\n\
                   \tScale: 1.5\n\
                   \x1b[01;32mOutput: \x1b[0;0m2 HDMI-A-2 84e4c24a\n\
                   \tenabled\n\
                   \tconnected\n\
                   \tGeometry: 0,0 1536x864\n\
                   \tScale: 1.25\n";

        let displays = parse_kscreen_doctor_text(raw);
        assert_eq!(displays.len(), 2);
        assert_eq!(displays[0].display_id, 1);
        assert_eq!((displays[0].offset_x, displays[0].offset_y), (1920, 0));
        assert_eq!((displays[0].logical_width, displays[0].logical_height), (1600, 900));
        assert_eq!(displays[0].scale_factor, 1.5);
        assert_eq!(displays[0].norm_to_physical(0.5, 0.5), (1920 + 1200, 675));

        assert_eq!(displays[1].display_id, 2);
        assert_eq!((displays[1].logical_width, displays[1].logical_height), (1536, 864));
        assert_eq!(displays[1].scale_factor, 1.25);
        assert_eq!(displays[1].norm_to_physical(1.0, 1.0), (1920, 1080));
    }

    #[test]
    fn parses_kwin_window_info_and_runner_uuids() {
        let info = "\
activities: 36a5cc44-9f8f-46b4-beff-29880b1acfbb
caption: CatbotV2 : catbot — Konsole
desktopFile: org.kde.konsole
resourceClass: org.kde.konsole
resourceName: konsole
uuid: {c3ca4f6a-6bc4-4799-83fd-115087774673}
";
        let ctx = parse_kwin_window_info(info).unwrap();
        assert_eq!(ctx.app_name, "konsole");
        assert_eq!(ctx.window_title, "CatbotV2 : catbot — Konsole");

        // Falls back to resourceClass, then desktopFile.
        let cls_only = "caption: Vault\nresourceClass: 1Password\n";
        assert_eq!(parse_kwin_window_info(cls_only).unwrap().app_name, "1Password");
        assert!(parse_kwin_window_info("fullscreen: false\n").is_none());

        let runner_out = r#"[Argument: a(sssida{sv}) {[Argument: (sssida{sv}) "0_{c3ca4f6a-6bc4-4799-83fd-115087774673}", "Konsole", "icon", 30, 0.7, [Argument: a{sv} {}]], [Argument: (sssida{sv}) "0_{11111111-2222-3333-4444-555555555555}", "Firefox", "icon", 30, 0.7, [Argument: a{sv} {}]]}]"#;
        assert_eq!(
            parse_kwin_runner_window_uuids(runner_out),
            vec![
                "{c3ca4f6a-6bc4-4799-83fd-115087774673}",
                "{11111111-2222-3333-4444-555555555555}",
            ]
        );
    }

    #[test]
    fn falls_back_to_qdbus_and_kscreen_text_and_captures_via_spectacle() {
        let mock = Arc::new(MockCommandRunner::new(|cmd| match cmd.program.as_str() {
            "kscreen-doctor" if cmd.has_arg("-j") => Ok(CommandOutput::failed(1, "no json")),
            "kscreen-doctor" if cmd.has_arg("-o") => Ok(CommandOutput::ok(
                "Output: 2 DP-1 x\n\tenabled\n\tconnected\n\tGeometry: 0,0 1600x900\n\tScale: 1.5\n",
            )),
            "qdbus6" => Err(io::Error::new(io::ErrorKind::NotFound, "missing")),
            "qdbus" if cmd.has_arg("org.kde.KWin.getWindowInfo") => Ok(CommandOutput::ok(
                "caption: Docs\nresourceName: firefox\n",
            )),
            "spectacle" => {
                let idx = cmd.args.iter().position(|a| a == "-o").unwrap();
                std::fs::write(&cmd.args[idx + 1], b"\x89PNG\r\n\x1a\nshot").unwrap();
                Ok(CommandOutput::ok(Vec::new()))
            }
            _ => Ok(CommandOutput::failed(1, "unexpected")),
        }));

        let target = KdeWaylandLiveTarget::with_runner(mock.clone())
            .with_display_id(2)
            .with_window_uuid("{c3ca4f6a-6bc4-4799-83fd-115087774673}");

        assert_eq!(target.kind(), DriveTargetKind::LiveDesktop);
        let geom = target.display_geometry();
        assert_eq!((geom.display_id, geom.scale_factor), (2, 1.5));
        assert_eq!(target.active_window().app_name, "firefox");
        assert!(target.capture_frame().unwrap().starts_with(b"\x89PNG"));

        // Verify non-interactive spectacle flags.
        let spec = mock
            .calls()
            .into_iter()
            .find(|c| c.program == "spectacle")
            .unwrap();
        assert!(spec.has_args(&["-b", "-n", "-o"]));

        // Read-only actuation always refuses.
        assert!(matches!(
            target.execute_action(&DriveAction::Scroll { delta_y: 120 }, &geom),
            Err(DriveError::Actuator(_))
        ));
    }

    #[test]
    fn spectacle_missing_or_empty_returns_actuator_error() {
        let missing = Arc::new(MockCommandRunner::not_installed());
        let t = KdeWaylandLiveTarget::with_runner(missing);
        assert!(matches!(
            t.capture_frame(),
            Err(DriveError::Actuator(msg)) if msg.contains("spectacle")
        ));

        let empty = Arc::new(MockCommandRunner::always_ok());
        let t2 = KdeWaylandLiveTarget::with_runner(empty);
        assert!(matches!(
            t2.capture_frame(),
            Err(DriveError::Actuator(msg)) if msg.contains("empty")
        ));
    }
}
