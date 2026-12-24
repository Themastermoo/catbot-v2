//! `DockerVirtualDesktopTarget` (`DriveTargetKind::VirtualDesktop`).
//!
//! Drives an isolated Xvfb/VNC desktop running inside a named Docker container.
//! All process invocations go through [`CommandRunner`] with raw argv arrays —
//! never `sh -c` string interpolation — and `xdotool type` / `key` / `search`
//! terminate option parsing with `--` so untrusted text cannot inject flags
//! or shell commands.

use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use computer_drive::{
    DisplayGeometry, DriveAction, DriveError, DriveTargetKind, DriveTargetPort, WindowContext,
};
use serde::{Deserialize, Serialize};

use crate::command::{CommandOutput, CommandRunner, SystemCommandRunner};

/// Capture command executed inside the sandbox container.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContainerCaptureTool {
    /// ImageMagick: `import -window root png:-`
    #[default]
    Import,
    /// `scrot -o -z -` (PNG to stdout)
    Scrot,
    /// `ffmpeg -loglevel error -f x11grab -video_size WxH -i <display> -frames:v 1 -f image2pipe -vcodec png -`
    Ffmpeg,
}

/// Configuration for [`DockerVirtualDesktopTarget`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DockerSandboxConfig {
    /// Named Docker container (e.g. `"catbot-sandbox"`).
    pub container_name: String,
    /// Image to run if the container does not exist yet.
    pub image: String,
    /// X11 display inside the container (e.g. `":99"`).
    pub display: String,
    /// Virtual display geometry (logical size + optional fractional DPI scale).
    pub geometry: DisplayGeometry,
    /// Tool used by `capture_frame` inside the container.
    pub capture_tool: ContainerCaptureTool,
    /// Docker `--network` value (defaults to `"none"` for offline isolation).
    pub network: Option<String>,
    /// Delay in milliseconds between typed characters (`xdotool type --delay`).
    pub type_delay_ms: u32,
    /// Extra `docker run` arguments inserted before the image name.
    pub extra_run_args: Vec<String>,
}

impl Default for DockerSandboxConfig {
    fn default() -> Self {
        Self {
            container_name: "catbot-sandbox".into(),
            image: "catbot/virtual-desktop:latest".into(),
            display: ":99".into(),
            geometry: DisplayGeometry {
                display_id: 0,
                offset_x: 0,
                offset_y: 0,
                logical_width: 1280,
                logical_height: 720,
                scale_factor: 1.0,
            },
            capture_tool: ContainerCaptureTool::Import,
            network: Some("none".into()),
            type_delay_ms: 12,
            extra_run_args: Vec::new(),
        }
    }
}

/// Observed state of the sandbox Docker container.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContainerState {
    Running,
    Stopped,
    Missing,
}

const MODIFIER_KEYS: &[&str] = &[
    "Shift_L",
    "Shift_R",
    "Control_L",
    "Control_R",
    "Alt_L",
    "Alt_R",
    "Super_L",
    "Super_R",
    "Meta_L",
    "Meta_R",
];

/// Validates a Docker container name so it cannot masquerade as a CLI flag.
pub fn validate_container_name(name: &str) -> Result<(), DriveError> {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return Err(DriveError::Actuator("container name cannot be empty".into()));
    };
    if !first.is_ascii_alphanumeric() {
        return Err(DriveError::Actuator(format!(
            "invalid container name '{name}': must start with an ASCII alphanumeric character"
        )));
    }
    if name.len() > 128
        || !chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
    {
        return Err(DriveError::Actuator(format!(
            "invalid container name '{name}': allowed characters are [A-Za-z0-9_.-] (max 128)"
        )));
    }
    Ok(())
}

/// Validates an X11 display string such as `":99"` or `":0.0"`.
pub fn validate_display(display: &str) -> Result<(), DriveError> {
    let Some(rest) = display.strip_prefix(':') else {
        return Err(DriveError::Actuator(format!(
            "invalid X11 display '{display}': expected ':<num>[.<screen>]'"
        )));
    };
    if rest.is_empty() {
        return Err(DriveError::Actuator(format!(
            "invalid X11 display '{display}': missing display number"
        )));
    }
    let mut parts = rest.split('.');
    let dpy_ok = parts
        .next()
        .is_some_and(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()));
    let scr_ok = match parts.next() {
        None => true,
        Some(p) => !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()),
    };
    if dpy_ok && scr_ok && parts.next().is_none() {
        Ok(())
    } else {
        Err(DriveError::Actuator(format!(
            "invalid X11 display '{display}': expected ':<num>[.<screen>]'"
        )))
    }
}

/// Normalizes common hotkey names into X11/xdotool keysyms.
pub fn normalize_keysym(raw: &str) -> Result<String, DriveError> {
    let key = raw.trim();
    if key.is_empty() {
        return Err(DriveError::Actuator("hotkey element cannot be empty".into()));
    }
    if key.contains(|c: char| c.is_whitespace() || c.is_control() || c == '+') {
        return Err(DriveError::Actuator(format!(
            "invalid hotkey element '{key}'"
        )));
    }
    let mapped = match key.to_ascii_lowercase().as_str() {
        "ctrl" | "control" => "ctrl",
        "alt" => "alt",
        "shift" => "shift",
        "super" | "meta" | "win" | "cmd" => "super",
        "enter" | "return" => "Return",
        "esc" | "escape" => "Escape",
        "tab" => "Tab",
        "space" => "space",
        "backspace" => "BackSpace",
        "delete" | "del" => "Delete",
        "home" => "Home",
        "end" => "End",
        "pageup" | "pgup" => "Page_Up",
        "pagedown" | "pgdn" => "Page_Down",
        "up" => "Up",
        "down" => "Down",
        "left" => "Left",
        "right" => "Right",
        _ => return Ok(key.to_string()),
    };
    Ok(mapped.to_string())
}

fn map_mouse_button(button: &str) -> Result<&'static str, DriveError> {
    match button.trim().to_ascii_lowercase().as_str() {
        "" | "left" | "1" => Ok("1"),
        "middle" | "2" => Ok("2"),
        "right" | "3" => Ok("3"),
        other => Err(DriveError::Actuator(format!(
            "unsupported mouse button '{other}'"
        ))),
    }
}

fn map_io_err(context: &str, err: io::Error) -> DriveError {
    if err.kind() == io::ErrorKind::NotFound {
        DriveError::Actuator(format!("{context}: 'docker' binary not found in PATH"))
    } else {
        DriveError::Actuator(format!("{context}: {err}"))
    }
}

/// Virtual desktop target backed by an isolated Docker Xvfb/VNC container.
pub struct DockerVirtualDesktopTarget {
    config: DockerSandboxConfig,
    runner: Arc<dyn CommandRunner>,
    modifier_releases: AtomicU64,
}

impl DockerVirtualDesktopTarget {
    /// Creates a target using [`SystemCommandRunner::default()`].
    pub fn new(config: DockerSandboxConfig) -> Result<Self, DriveError> {
        Self::with_runner(config, Arc::new(SystemCommandRunner::default()))
    }

    /// Creates a target with an injected [`CommandRunner`] (for deterministic tests).
    pub fn with_runner(
        config: DockerSandboxConfig,
        runner: Arc<dyn CommandRunner>,
    ) -> Result<Self, DriveError> {
        validate_container_name(&config.container_name)?;
        validate_display(&config.display)?;
        Ok(Self {
            config,
            runner,
            modifier_releases: AtomicU64::new(0),
        })
    }

    pub fn config(&self) -> &DockerSandboxConfig {
        &self.config
    }

    /// Number of times [`DriveTargetPort::release_all_modifiers`] has been invoked.
    pub fn modifier_release_count(&self) -> u64 {
        self.modifier_releases.load(Ordering::SeqCst)
    }

    /// Read-only probe checking whether the Docker CLI and daemon are reachable.
    pub fn is_docker_available(&self) -> bool {
        self.runner
            .run(
                "docker",
                &[
                    "info".into(),
                    "--format".into(),
                    "{{.ServerVersion}}".into(),
                ],
            )
            .is_ok_and(|out| out.success() && !out.stdout_text().trim().is_empty())
    }

    /// Inspects whether the configured sandbox container is running, stopped, or missing.
    pub fn container_state(&self) -> Result<ContainerState, DriveError> {
        let out = self
            .runner
            .run(
                "docker",
                &[
                    "inspect".into(),
                    "-f".into(),
                    "{{.State.Running}}".into(),
                    self.config.container_name.clone(),
                ],
            )
            .map_err(|e| map_io_err("docker inspect", e))?;
        if !out.success() {
            let err = out.stderr_text().to_ascii_lowercase();
            if err.contains("no such object") || err.contains("no such container") {
                return Ok(ContainerState::Missing);
            }
            return Err(DriveError::Actuator(format!(
                "docker inspect failed for '{}': {}",
                self.config.container_name,
                out.failure_summary()
            )));
        }
        match out.stdout_text().trim() {
            "true" => Ok(ContainerState::Running),
            "false" => Ok(ContainerState::Stopped),
            other => Err(DriveError::Actuator(format!(
                "unexpected docker inspect state '{other}' for '{}'",
                self.config.container_name
            ))),
        }
    }

    /// Ensures the sandbox container exists and is running (idempotent).
    pub fn ensure_running(&self) -> Result<(), DriveError> {
        match self.container_state()? {
            ContainerState::Running => Ok(()),
            ContainerState::Stopped => {
                let out = self
                    .run_docker(&["start".into(), self.config.container_name.clone()], "docker start")?;
                Self::require_ok(out, "docker start")?;
                Ok(())
            }
            ContainerState::Missing => {
                let (w, h) = crate::frames::physical_extent(&self.config.geometry);
                let mut args = vec![
                    "run".into(),
                    "-d".into(),
                    "--name".into(),
                    self.config.container_name.clone(),
                    "--security-opt".into(),
                    "no-new-privileges".into(),
                    "--shm-size".into(),
                    "1g".into(),
                    "-e".into(),
                    format!("DISPLAY={}", self.config.display),
                    "-e".into(),
                    format!("VNC_RESOLUTION={w}x{h}"),
                ];
                if let Some(net) = &self.config.network {
                    args.push("--network".into());
                    args.push(net.clone());
                }
                args.extend(self.config.extra_run_args.iter().cloned());
                args.push(self.config.image.clone());
                let out = self.run_docker(&args, "docker run")?;
                Self::require_ok(out, "docker run")?;
                Ok(())
            }
        }
    }

    /// Stops the sandbox container (`docker stop <container>`).
    pub fn stop_container(&self) -> Result<(), DriveError> {
        let out = self.run_docker(
            &["stop".into(), self.config.container_name.clone()],
            "docker stop",
        )?;
        Self::require_ok(out, "docker stop")?;
        Ok(())
    }

    fn run_docker(&self, args: &[String], ctx: &str) -> Result<CommandOutput, DriveError> {
        self.runner.run("docker", args).map_err(|e| map_io_err(ctx, e))
    }

    fn exec_in_container(
        &self,
        cmd_and_args: &[String],
        ctx: &str,
    ) -> Result<CommandOutput, DriveError> {
        let mut args = Vec::with_capacity(cmd_and_args.len() + 4);
        args.push("exec".into());
        args.push("-e".into());
        args.push(format!("DISPLAY={}", self.config.display));
        args.push(self.config.container_name.clone());
        args.extend(cmd_and_args.iter().cloned());
        self.run_docker(&args, ctx)
    }

    fn require_ok(out: CommandOutput, ctx: &str) -> Result<CommandOutput, DriveError> {
        if out.success() {
            Ok(out)
        } else {
            Err(DriveError::Actuator(format!(
                "{ctx} failed: {}",
                out.failure_summary()
            )))
        }
    }

    /// Builds the argv slice executed inside the container for `action`.
    pub fn build_action_argv(
        &self,
        action: &DriveAction,
        geom: &DisplayGeometry,
    ) -> Result<Vec<String>, DriveError> {
        match action {
            DriveAction::Click {
                norm_x,
                norm_y,
                button,
            } => {
                let (x, y) = geom.norm_to_physical(*norm_x, *norm_y);
                let btn = map_mouse_button(button)?;
                Ok(vec![
                    "xdotool".into(),
                    "mousemove".into(),
                    "--sync".into(),
                    x.to_string(),
                    y.to_string(),
                    "click".into(),
                    btn.into(),
                ])
            }
            DriveAction::TypeText { text } => Ok(vec![
                "xdotool".into(),
                "type".into(),
                "--clearmodifiers".into(),
                "--delay".into(),
                self.config.type_delay_ms.to_string(),
                "--".into(),
                // Raw argv element after `--`: shell metacharacters and leading `-` are inert.
                text.clone(),
            ]),
            DriveAction::Hotkey { keys } => {
                if keys.is_empty() {
                    return Err(DriveError::Actuator("hotkey list cannot be empty".into()));
                }
                let normalized: Vec<String> = keys
                    .iter()
                    .map(|k| normalize_keysym(k))
                    .collect::<Result<_, _>>()?;
                Ok(vec![
                    "xdotool".into(),
                    "key".into(),
                    "--clearmodifiers".into(),
                    "--".into(),
                    normalized.join("+"),
                ])
            }
            DriveAction::Scroll { delta_y } => {
                if *delta_y == 0 {
                    return Err(DriveError::Actuator("scroll delta_y cannot be 0".into()));
                }
                // X11 convention: button 4 scrolls up (positive delta_y), button 5 scrolls down.
                let button = if *delta_y > 0 { "4" } else { "5" };
                let repeat = (delta_y.unsigned_abs() / 120).clamp(1, 50);
                Ok(vec![
                    "xdotool".into(),
                    "click".into(),
                    "--repeat".into(),
                    repeat.to_string(),
                    button.into(),
                ])
            }
            DriveAction::FocusWindow { app_name } => {
                if app_name.trim().is_empty() {
                    return Err(DriveError::Actuator(
                        "focus window app_name cannot be empty".into(),
                    ));
                }
                Ok(vec![
                    "xdotool".into(),
                    "search".into(),
                    "--onlyvisible".into(),
                    "--class".into(),
                    "--".into(),
                    app_name.clone(),
                    "windowactivate".into(),
                ])
            }
        }
    }

    fn build_capture_argv(&self) -> Vec<String> {
        match self.config.capture_tool {
            ContainerCaptureTool::Import => {
                vec!["import".into(), "-window".into(), "root".into(), "png:-".into()]
            }
            ContainerCaptureTool::Scrot => {
                vec!["scrot".into(), "-o".into(), "-z".into(), "-".into()]
            }
            ContainerCaptureTool::Ffmpeg => {
                let (w, h) = crate::frames::physical_extent(&self.config.geometry);
                vec![
                    "ffmpeg".into(),
                    "-loglevel".into(),
                    "error".into(),
                    "-f".into(),
                    "x11grab".into(),
                    "-video_size".into(),
                    format!("{w}x{h}"),
                    "-i".into(),
                    self.config.display.clone(),
                    "-frames:v".into(),
                    "1".into(),
                    "-f".into(),
                    "image2pipe".into(),
                    "-vcodec".into(),
                    "png".into(),
                    "-".into(),
                ]
            }
        }
    }

    fn query_active_window_field(&self, window_id: &str, subcmd: &str) -> Option<String> {
        let out = self
            .exec_in_container(&["xdotool".into(), subcmd.into(), window_id.into()], subcmd)
            .ok()?;
        if !out.success() {
            return None;
        }
        let val = out.stdout_text().trim().to_string();
        (!val.is_empty()).then_some(val)
    }
}

impl DriveTargetPort for DockerVirtualDesktopTarget {
    fn kind(&self) -> DriveTargetKind {
        DriveTargetKind::VirtualDesktop
    }

    fn active_window(&self) -> WindowContext {
        let Ok(out) = self.exec_in_container(
            &["xdotool".into(), "getactivewindow".into()],
            "xdotool getactivewindow",
        ) else {
            return WindowContext {
                app_name: "unknown".into(),
                window_title: String::new(),
            };
        };
        if !out.success() {
            return WindowContext {
                app_name: "unknown".into(),
                window_title: String::new(),
            };
        }
        let wid = out.stdout_text().trim().to_string();
        if wid.is_empty() || !wid.chars().all(|c| c.is_ascii_digit()) {
            return WindowContext {
                app_name: "unknown".into(),
                window_title: String::new(),
            };
        }
        let app_name = self
            .query_active_window_field(&wid, "getwindowclassname")
            .unwrap_or_else(|| "unknown".into());
        let window_title = self
            .query_active_window_field(&wid, "getwindowname")
            .unwrap_or_default();
        WindowContext {
            app_name,
            window_title,
        }
    }

    fn display_geometry(&self) -> DisplayGeometry {
        self.config.geometry.clone()
    }

    fn capture_frame(&self) -> Result<Vec<u8>, DriveError> {
        let argv = self.build_capture_argv();
        let out = self.exec_in_container(&argv, "container capture_frame")?;
        let out = Self::require_ok(out, "container capture_frame")?;
        if out.stdout.is_empty() {
            return Err(DriveError::Actuator(
                "container capture_frame returned empty output".into(),
            ));
        }
        Ok(out.stdout)
    }

    fn execute_action(
        &self,
        action: &DriveAction,
        geom: &DisplayGeometry,
    ) -> Result<(), DriveError> {
        let argv = self.build_action_argv(action, geom)?;
        let out = self.exec_in_container(&argv, "container xdotool")?;
        Self::require_ok(out, "container xdotool")?;
        Ok(())
    }

    fn release_all_modifiers(&self) {
        self.modifier_releases.fetch_add(1, Ordering::SeqCst);
        let mut argv = vec!["xdotool".into(), "keyup".into()];
        argv.extend(MODIFIER_KEYS.iter().map(|k| (*k).to_string()));
        let _ = self.exec_in_container(&argv, "container release_all_modifiers");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::command::{MockCommandRunner, RecordedCommand};

    fn test_config() -> DockerSandboxConfig {
        DockerSandboxConfig {
            geometry: DisplayGeometry {
                display_id: 0,
                offset_x: 100,
                offset_y: 50,
                logical_width: 1600,
                logical_height: 1000,
                scale_factor: 1.25,
            },
            ..DockerSandboxConfig::default()
        }
    }

    #[test]
    fn validates_container_names_and_displays() {
        assert!(validate_container_name("catbot-sandbox").is_ok());
        assert!(validate_container_name("box_1.dev").is_ok());
        assert!(validate_container_name("").is_err());
        assert!(validate_container_name("--privileged").is_err());
        assert!(validate_container_name("box;rm -rf /").is_err());

        assert!(validate_display(":99").is_ok());
        assert!(validate_display(":0.0").is_ok());
        assert!(validate_display("99").is_err());
        assert!(validate_display(":99;id").is_err());
        assert!(validate_display(":").is_err());
    }

    #[test]
    fn lifecycle_ensure_running_handles_missing_stopped_and_running() {
        let missing = Arc::new(MockCommandRunner::new(|cmd| {
            if cmd.has_arg("inspect") {
                Ok(CommandOutput::failed(
                    1,
                    "Error: No such object: catbot-sandbox",
                ))
            } else {
                Ok(CommandOutput::ok("deadbeef\n"))
            }
        }));
        let t = DockerVirtualDesktopTarget::with_runner(test_config(), missing.clone()).unwrap();
        assert_eq!(t.container_state().unwrap(), ContainerState::Missing);
        t.ensure_running().unwrap();
        let calls = missing.calls();
        assert!(calls.iter().any(|c| c.has_args(&["run", "-d", "--name", "catbot-sandbox"])));
        let run_cmd = calls.iter().find(|c| c.has_arg("run")).unwrap();
        assert!(run_cmd.has_args(&["--network", "none"]));
        assert!(run_cmd.has_args(&["-e", "VNC_RESOLUTION=2000x1250"]));
        assert!(!run_cmd.has_arg("sh"));

        let stopped = Arc::new(MockCommandRunner::new(|cmd| {
            if cmd.has_arg("inspect") {
                Ok(CommandOutput::ok("false\n"))
            } else {
                Ok(CommandOutput::ok("catbot-sandbox\n"))
            }
        }));
        let t2 = DockerVirtualDesktopTarget::with_runner(test_config(), stopped.clone()).unwrap();
        t2.ensure_running().unwrap();
        assert!(stopped.calls().iter().any(|c| c.has_args(&["start", "catbot-sandbox"])));

        let running = Arc::new(MockCommandRunner::new(|cmd| {
            if cmd.has_arg("inspect") {
                Ok(CommandOutput::ok("true\n"))
            } else {
                Ok(CommandOutput::ok(Vec::new()))
            }
        }));
        let t3 = DockerVirtualDesktopTarget::with_runner(test_config(), running.clone()).unwrap();
        t3.ensure_running().unwrap();
        assert_eq!(running.calls().len(), 1);
        t3.stop_container().unwrap();
        assert!(running.calls().iter().any(|c| c.has_args(&["stop", "catbot-sandbox"])));
    }

    #[test]
    fn probes_docker_availability_and_handles_missing_binary() {
        let missing = Arc::new(MockCommandRunner::not_installed());
        let t = DockerVirtualDesktopTarget::with_runner(test_config(), missing).unwrap();
        assert!(!t.is_docker_available());
        let err = t.container_state().unwrap_err();
        assert!(matches!(err, DriveError::Actuator(msg) if msg.contains("not found")));

        let ok = Arc::new(MockCommandRunner::new(|_| Ok(CommandOutput::ok("29.1.3\n"))));
        let t2 = DockerVirtualDesktopTarget::with_runner(test_config(), ok).unwrap();
        assert!(t2.is_docker_available());
    }

    #[test]
    fn builds_safe_argv_for_all_actions_and_capture_tools() {
        let mock = Arc::new(MockCommandRunner::new(|cmd: &RecordedCommand| {
            if cmd.has_arg("import") || cmd.has_arg("scrot") || cmd.has_arg("ffmpeg") {
                Ok(CommandOutput::ok(b"\x89PNG\r\n\x1a\nfake".to_vec()))
            } else {
                Ok(CommandOutput::ok(Vec::new()))
            }
        }));
        let cfg = test_config();
        let geom = cfg.geometry.clone();
        let t = DockerVirtualDesktopTarget::with_runner(cfg.clone(), mock.clone()).unwrap();

        // Click: 0.5 * 1600 * 1.25 + 100 = 1100; 0.4 * 1000 * 1.25 + 50 = 550.
        t.execute_action(
            &DriveAction::Click {
                norm_x: 0.5,
                norm_y: 0.4,
                button: "right".into(),
            },
            &geom,
        )
        .unwrap();

        // Hotkey normalizes aliases.
        t.execute_action(
            &DriveAction::Hotkey {
                keys: vec!["Ctrl".into(), "Shift".into(), "Esc".into()],
            },
            &geom,
        )
        .unwrap();

        // Scroll maps positive up to button 4, negative down to button 5.
        t.execute_action(&DriveAction::Scroll { delta_y: 240 }, &geom)
            .unwrap();
        t.execute_action(&DriveAction::Scroll { delta_y: -120 }, &geom)
            .unwrap();

        // FocusWindow uses `--` before app_name.
        t.execute_action(
            &DriveAction::FocusWindow {
                app_name: "-odd-app".into(),
            },
            &geom,
        )
        .unwrap();

        // Capture returns bytes.
        let frame = t.capture_frame().unwrap();
        assert!(frame.starts_with(b"\x89PNG"));

        let calls = mock.calls();
        assert!(calls[0].has_args(&["xdotool", "mousemove", "--sync", "1100", "550", "click", "3"]));
        assert!(calls[1].has_args(&["xdotool", "key", "--clearmodifiers", "--", "ctrl+shift+Escape"]));
        assert!(calls[2].has_args(&["xdotool", "click", "--repeat", "2", "4"]));
        assert!(calls[3].has_args(&["xdotool", "click", "--repeat", "1", "5"]));
        assert!(calls[4].has_args(&[
            "xdotool",
            "search",
            "--onlyvisible",
            "--class",
            "--",
            "-odd-app",
            "windowactivate"
        ]));
        assert!(calls[5].has_args(&["import", "-window", "root", "png:-"]));

        // Reject invalid inputs.
        assert!(t.build_action_argv(&DriveAction::Hotkey { keys: vec![] }, &geom).is_err());
        assert!(t.build_action_argv(&DriveAction::Scroll { delta_y: 0 }, &geom).is_err());
        assert!(
            t.build_action_argv(
                &DriveAction::Click {
                    norm_x: 0.5,
                    norm_y: 0.5,
                    button: "bogus".into()
                },
                &geom
            )
            .is_err()
        );

        // Check scrot & ffmpeg capture argvs.
        let mut scrot_cfg = cfg.clone();
        scrot_cfg.capture_tool = ContainerCaptureTool::Scrot;
        let ts = DockerVirtualDesktopTarget::with_runner(scrot_cfg, mock.clone()).unwrap();
        assert_eq!(ts.build_capture_argv(), vec!["scrot", "-o", "-z", "-"]);

        let mut ff_cfg = cfg;
        ff_cfg.capture_tool = ContainerCaptureTool::Ffmpeg;
        let tf = DockerVirtualDesktopTarget::with_runner(ff_cfg, mock).unwrap();
        let ff_argv = tf.build_capture_argv();
        assert!(ff_argv.windows(2).any(|w| w == ["-video_size", "2000x1250"]));
    }
}
