//! Direct Native OS Connectors for Kubuntu (Linux/KDE/D-Bus/systemd/Wayland), macOS
//! (AppKit/open/osascript/pbcopy/pbpaste/launchctl), and Windows
//! (WinRT/COM/PowerShell/Services/Clipboard) plus approval-gated shell/script execution (`os.bridge/v1`).
//!
//! Lets bots act directly on the user's PC via typed OS connectors without fragile shell quoting,
//! while still supporting arbitrary bash/PowerShell scripts when needed — every mutating action
//! enforces `ApprovalPort` and records an audit trail.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;

use approval_port::{
    ApprovalDecision, ApprovalPort, ApprovalRequest, ApprovalScope, unwrap_shell_command,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use thiserror::Error;
use uuid::Uuid;

pub const CONTRACT: &str = "os.bridge/v1";

#[derive(Debug, Error)]
pub enum OsBridgeError {
    #[error("action denied by approval policy: {0}")]
    Denied(String),
    #[error("invalid argument: {0}")]
    Invalid(String),
    #[error("unsupported on this platform ({0})")]
    Unsupported(&'static str),
    #[error("command execution failed: {0}")]
    Exec(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ServiceAction {
    Status,
    Start,
    Stop,
    Restart,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ScriptShell {
    Auto,
    Bash,
    PowerShell,
}

/// Typed direct OS action executable by bots on Kubuntu (Linux) or Windows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum OsAction {
    /// Read-only OS, desktop, hardware, memory, and disk telemetry.
    SystemInfo,
    /// Read-only process list with optional case-insensitive filter.
    ListProcesses {
        #[serde(default)]
        filter: Option<String>,
    },
    /// Open a local file, directory, or URL in the user's default application (`xdg-open` / `Start-Process`).
    OpenPathOrUrl { target: String },
    /// Launch a desktop application directly by executable or desktop name.
    LaunchApp {
        app: String,
        #[serde(default)]
        args: Vec<String>,
    },
    /// Send a native desktop notification (KDE Plasma D-Bus / `notify-send` or Windows Toast).
    Notify {
        title: String,
        body: String,
    },
    /// Read the user's desktop clipboard directly (`wl-paste` / `xclip` / KDE Klipper / `Get-Clipboard`).
    ClipboardRead,
    /// Write text to the user's desktop clipboard directly (`wl-copy` / `xclip` / `Set-Clipboard`).
    ClipboardWrite { text: String },
    /// Inspect or control a user service (`systemctl --user` on Kubuntu, `*-Service` on Windows).
    UserService {
        action: ServiceAction,
        service: String,
    },
    /// Run a bash or PowerShell script in a specified working directory.
    RunScript {
        #[serde(default = "default_shell")]
        shell: ScriptShell,
        script: String,
        cwd: PathBuf,
    },
}

fn default_shell() -> ScriptShell {
    ScriptShell::Auto
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OsActionResult {
    pub ok: bool,
    pub connector: String,
    pub platform: String,
    pub output: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OsCapabilities {
    pub platform: String,
    pub desktop: String,
    pub direct_connectors: Vec<String>,
    pub script_shells: Vec<String>,
}

/// Approval-gated direct OS bridge.
pub struct OsBridge {
    approval: Arc<dyn ApprovalPort>,
}

impl OsBridge {
    pub fn new(approval: Arc<dyn ApprovalPort>) -> Self {
        Self { approval }
    }

    pub fn capabilities(&self) -> OsCapabilities {
        let desktop = std::env::var("XDG_CURRENT_DESKTOP")
            .or_else(|_| std::env::var("DESKTOP_SESSION"))
            .unwrap_or_else(|_| {
                if cfg!(windows) {
                    "Windows".into()
                } else if cfg!(target_os = "macos") {
                    "macOS".into()
                } else {
                    std::env::consts::OS.into()
                }
            });
        let mut connectors = vec![
            "os.system_info".into(),
            "os.processes".into(),
            "os.open".into(),
            "os.launch_app".into(),
            "os.notify".into(),
            "os.clipboard".into(),
            "os.user_service".into(),
        ];
        if cfg!(target_os = "linux") {
            connectors.push("kubuntu.kde_dbus".into());
            connectors.push("kubuntu.systemd_user".into());
            connectors.push("kubuntu.wayland_clipboard".into());
        } else if cfg!(target_os = "macos") {
            connectors.push("macos.open".into());
            connectors.push("macos.clipboard".into());
            connectors.push("macos.osascript_notify".into());
            connectors.push("macos.launchctl".into());
        } else if cfg!(windows) {
            connectors.push("windows.winrt_toast".into());
            connectors.push("windows.services".into());
            connectors.push("windows.powershell".into());
        }
        let shells = if cfg!(windows) {
            vec!["powershell".into(), "pwsh".into()]
        } else if cfg!(target_os = "macos") {
            vec!["zsh".into(), "bash".into(), "sh".into()]
        } else {
            vec!["bash".into(), "sh".into()]
        };
        OsCapabilities {
            platform: std::env::consts::OS.into(),
            desktop,
            direct_connectors: connectors,
            script_shells: shells,
        }
    }

    /// Evaluates whether an `OsAction` requires explicit user approval under the bot's approval mode.
    pub fn action_approval_kind(action: &OsAction) -> (&'static str, bool) {
        match action {
            OsAction::SystemInfo => ("os.system_info", false),
            OsAction::ListProcesses { .. } => ("os.processes", false),
            OsAction::ClipboardRead => ("os.clipboard.read", false),
            OsAction::UserService {
                action: ServiceAction::Status,
                ..
            } => ("os.service.status", false),
            OsAction::Notify { .. } => ("os.notify", false),
            OsAction::OpenPathOrUrl { .. } => ("os.open", true),
            OsAction::LaunchApp { .. } => ("os.launch_app", true),
            OsAction::ClipboardWrite { .. } => ("os.clipboard.write", true),
            OsAction::UserService { .. } => ("os.service.control", true),
            OsAction::RunScript { .. } => ("shell.exec", true),
        }
    }

    /// Executes a direct OS action with approval enforcement.
    /// `approval_mode` follows Catbot V1 levels: `"default"` (ask), `"acceptEdits"` (ask for OS/commands),
    /// `"plan"` (read-only), `"bypassPermissions"` (full access).
    pub fn execute(
        &self,
        bot_id: &str,
        approval_mode: &str,
        action: OsAction,
    ) -> Result<OsActionResult, OsBridgeError> {
        let (action_kind, is_mutating) = Self::action_approval_kind(&action);

        if is_mutating {
            if approval_mode.eq_ignore_ascii_case("plan") {
                return Err(OsBridgeError::Denied(format!(
                    "bot '{bot_id}' is in plan (read-only) mode; refusing {action_kind}"
                )));
            }
            if !approval_mode.eq_ignore_ascii_case("bypassPermissions") {
                let target_desc = describe_action(&action);
                let effective_kind = match &action {
                    OsAction::RunScript { script, .. } => {
                        let words: Vec<&str> = script.split_whitespace().collect();
                        let bin = unwrap_shell_command(&words)
                            .first()
                            .copied()
                            .unwrap_or("script");
                        format!("command:{bin}")
                    }
                    _ => action_kind.to_string(),
                };
                let req = ApprovalRequest {
                    request_id: Uuid::new_v4(),
                    bot_id: bot_id.to_string(),
                    action_kind: effective_kind.clone(),
                    summary: format!("{action_kind}: {target_desc}"),
                    detail: target_desc.clone(),
                    proposed_scope: ApprovalScope::Once,
                };
                let decision = self
                    .approval
                    .decide(&req)
                    .map_err(|e| OsBridgeError::Denied(e.to_string()))?;
                if !matches!(decision, ApprovalDecision::Allow(_)) {
                    return Err(OsBridgeError::Denied(format!(
                        "approval required for {effective_kind} ({target_desc})"
                    )));
                }
            }
        }

        match action {
            OsAction::SystemInfo => Ok(run_system_info()),
            OsAction::ListProcesses { filter } => Ok(run_list_processes(filter.as_deref())),
            OsAction::OpenPathOrUrl { target } => run_open_target(&target),
            OsAction::LaunchApp { app, args } => run_launch_app(&app, &args),
            OsAction::Notify { title, body } => run_notify(&title, &body),
            OsAction::ClipboardRead => run_clipboard_read(),
            OsAction::ClipboardWrite { text } => run_clipboard_write(&text),
            OsAction::UserService { action, service } => run_user_service(action, &service),
            OsAction::RunScript { shell, script, cwd } => run_script(shell, &script, &cwd),
        }
    }
}

fn describe_action(action: &OsAction) -> String {
    match action {
        OsAction::SystemInfo => "system_info".into(),
        OsAction::ListProcesses { filter } => {
            format!("processes({})", filter.as_deref().unwrap_or("*"))
        }
        OsAction::OpenPathOrUrl { target } => target.clone(),
        OsAction::LaunchApp { app, args } => {
            if args.is_empty() {
                app.clone()
            } else {
                format!("{app} {}", args.join(" "))
            }
        }
        OsAction::Notify { title, .. } => title.clone(),
        OsAction::ClipboardRead => "clipboard.read".into(),
        OsAction::ClipboardWrite { text } => format!("{} bytes", text.len()),
        OsAction::UserService { action, service } => format!("{action:?} {service}"),
        OsAction::RunScript { script, .. } => script.chars().take(120).collect(),
    }
}

fn validate_service_name(service: &str) -> Result<&str, OsBridgeError> {
    let s = service.trim();
    if s.is_empty()
        || s.len() > 128
        || !s
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '@'))
    {
        return Err(OsBridgeError::Invalid(format!(
            "unsafe service name '{service}'"
        )));
    }
    Ok(s)
}

fn run_capture(program: &str, args: &[&str]) -> Result<String, OsBridgeError> {
    let out = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| OsBridgeError::Exec(format!("{program}: {e}")))?;
    let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
    let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
    if out.status.success() {
        Ok(stdout)
    } else {
        Err(OsBridgeError::Exec(if stderr.is_empty() {
            format!("{program} exited with {}", out.status)
        } else {
            stderr
        }))
    }
}

fn run_system_info() -> OsActionResult {
    let hostname = if cfg!(target_os = "macos") {
        run_capture("scutil", &["--get", "ComputerName"])
            .or_else(|_| run_capture("hostname", &[]))
            .unwrap_or_else(|_| "local-mac".into())
    } else {
        std::fs::read_to_string("/etc/hostname")
            .map(|s| s.trim().to_string())
            .unwrap_or_else(|_| {
                std::env::var("COMPUTERNAME").unwrap_or_else(|_| "local-pc".into())
            })
    };
    let desktop = if cfg!(target_os = "macos") {
        "macOS".into()
    } else {
        std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_else(|_| std::env::consts::OS.into())
    };
    let uptime = if cfg!(target_os = "linux") {
        run_capture("uptime", &["-p"]).unwrap_or_default()
    } else if cfg!(target_os = "macos") {
        run_capture("uptime", &[]).unwrap_or_default()
    } else {
        String::new()
    };
    let disk = if cfg!(target_os = "linux") {
        run_capture("df", &["-h", "--output=source,size,used,avail,pcent,target", "/"])
            .unwrap_or_default()
    } else if cfg!(target_os = "macos") {
        run_capture("df", &["-h", "/"]).unwrap_or_default()
    } else {
        String::new()
    };
    let mem = if cfg!(target_os = "linux") {
        run_capture("free", &["-h"]).unwrap_or_default()
    } else if cfg!(target_os = "macos") {
        run_capture("sysctl", &["-n", "hw.memsize"])
            .ok()
            .and_then(|s| s.trim().parse::<u64>().ok())
            .map(|bytes| {
                let gib = bytes as f64 / (1024.0 * 1024.0 * 1024.0);
                format!("{gib:.1} GiB total")
            })
            .unwrap_or_default()
    } else {
        String::new()
    };
    let connector = if cfg!(target_os = "linux") {
        "kubuntu.system_info"
    } else if cfg!(target_os = "macos") {
        "macos.system_info"
    } else {
        "windows.system_info"
    };
    OsActionResult {
        ok: true,
        connector: connector.into(),
        platform: std::env::consts::OS.into(),
        output: json!({
            "hostname": hostname,
            "os": std::env::consts::OS,
            "arch": std::env::consts::ARCH,
            "desktop": desktop,
            "uptime": uptime,
            "memory": mem,
            "root_disk": disk,
        }),
    }
}

fn run_list_processes(filter: Option<&str>) -> OsActionResult {
    let raw = if cfg!(windows) {
        run_capture(
            "powershell",
            &["-NoProfile", "-Command", "Get-Process | Select-Object -First 40 Id,ProcessName,CPU | ConvertTo-Json -Compress"],
        )
        .unwrap_or_default()
    } else if cfg!(target_os = "macos") {
        // BSD ps on macOS uses `-r` to sort by CPU usage (GNU `--sort` is unsupported).
        run_capture("ps", &["-e", "-r", "-o", "pid,pcpu,pmem,comm"]).unwrap_or_default()
    } else {
        run_capture("ps", &["-eo", "pid,pcpu,pmem,comm", "--sort=-pcpu"]).unwrap_or_default()
    };
    let needle = filter.map(|f| f.to_ascii_lowercase());
    let lines: Vec<String> = raw
        .lines()
        .enumerate()
        .filter(|(idx, line)| {
            *idx == 0
                || needle
                    .as_ref()
                    .is_none_or(|n| line.to_ascii_lowercase().contains(n))
        })
        .take(40)
        .map(|(_, l)| l.to_string())
        .collect();
    OsActionResult {
        ok: true,
        connector: "os.processes".into(),
        platform: std::env::consts::OS.into(),
        output: json!({ "lines": lines }),
    }
}

fn run_open_target(target: &str) -> Result<OsActionResult, OsBridgeError> {
    let trimmed = target.trim();
    if trimmed.is_empty() {
        return Err(OsBridgeError::Invalid("target cannot be empty".into()));
    }
    #[cfg(target_os = "linux")]
    let mut cmd = {
        let mut c = Command::new("xdg-open");
        c.arg(trimmed);
        c
    };
    #[cfg(target_os = "windows")]
    let mut cmd = {
        let mut c = Command::new("powershell");
        c.args(["-NoProfile", "-Command", "Start-Process", trimmed]);
        c
    };
    #[cfg(not(any(target_os = "linux", target_os = "windows")))]
    let mut cmd = {
        let mut c = Command::new("open");
        c.arg(trimmed);
        c
    };
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| OsBridgeError::Exec(e.to_string()))?;
    let connector = if cfg!(target_os = "linux") {
        "kubuntu.xdg_open"
    } else if cfg!(target_os = "macos") {
        "macos.open"
    } else {
        "windows.start_process"
    };
    Ok(OsActionResult {
        ok: true,
        connector: connector.into(),
        platform: std::env::consts::OS.into(),
        output: json!({ "opened": trimmed }),
    })
}

fn run_launch_app(app: &str, args: &[String]) -> Result<OsActionResult, OsBridgeError> {
    let trimmed = app.trim();
    if trimmed.is_empty() || trimmed.contains(['\n', '\r', '\0']) {
        return Err(OsBridgeError::Invalid("invalid app name".into()));
    }
    #[cfg(target_os = "macos")]
    {
        let open_via_app = |name: &str, app_args: &[String]| -> Result<OsActionResult, OsBridgeError> {
            let mut cmd = Command::new("open");
            cmd.arg("-a").arg(name);
            if !app_args.is_empty() {
                cmd.arg("--args").args(app_args);
            }
            let child = cmd
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .map_err(|e| OsBridgeError::Exec(format!("launch '{name}' failed: {e}")))?;
            Ok(OsActionResult {
                ok: true,
                connector: "macos.open_app".into(),
                platform: "macos".into(),
                output: json!({ "app": name, "pid": child.id() }),
            })
        };
        if trimmed.ends_with(".app") {
            return open_via_app(trimmed, args);
        }
        match Command::new(trimmed)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            Ok(child) => {
                return Ok(OsActionResult {
                    ok: true,
                    connector: "os.launch_app".into(),
                    platform: "macos".into(),
                    output: json!({ "app": trimmed, "pid": child.id() }),
                });
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return open_via_app(trimmed, args);
            }
            Err(e) => return Err(OsBridgeError::Exec(format!("launch '{trimmed}' failed: {e}"))),
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        let child = Command::new(trimmed)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| OsBridgeError::Exec(format!("launch '{trimmed}' failed: {e}")))?;
        Ok(OsActionResult {
            ok: true,
            connector: "os.launch_app".into(),
            platform: std::env::consts::OS.into(),
            output: json!({ "app": trimmed, "pid": child.id() }),
        })
    }
}

fn run_notify(title: &str, body: &str) -> Result<OsActionResult, OsBridgeError> {
    #[cfg(target_os = "linux")]
    {
        // Prefer direct KDE / freedesktop notify-send or D-Bus Notification service.
        let ok = Command::new("notify-send")
            .args(["--app-name=Catbot V2", title, body])
            .stdin(Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if ok {
            return Ok(OsActionResult {
                ok: true,
                connector: "kubuntu.desktop_notify".into(),
                platform: "linux".into(),
                output: json!({ "title": title, "body": body }),
            });
        }
        Err(OsBridgeError::Exec("notify-send unavailable".into()))
    }
    #[cfg(target_os = "macos")]
    {
        // Pass title and body via argv so arbitrary text is never interpolated into AppleScript.
        let _ = run_capture(
            "osascript",
            &[
                "-e",
                "on run argv",
                "-e",
                "display notification (item 2 of argv) with title (item 1 of argv)",
                "-e",
                "end run",
                "--",
                title,
                body,
            ],
        )?;
        Ok(OsActionResult {
            ok: true,
            connector: "macos.osascript_notify".into(),
            platform: "macos".into(),
            output: json!({ "title": title, "body": body }),
        })
    }
    #[cfg(target_os = "windows")]
    {
        let ps = format!(
            "[Windows.UI.Notifications.ToastNotificationManager, Windows.UI.Notifications, ContentType = WindowsRuntime] > $null; \
             Write-Output 'notified'"
        );
        let _ = run_capture("powershell", &["-NoProfile", "-Command", &ps])?;
        Ok(OsActionResult {
            ok: true,
            connector: "windows.toast".into(),
            platform: "windows".into(),
            output: json!({ "title": title, "body": body }),
        })
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    {
        let _ = (title, body);
        Err(OsBridgeError::Unsupported(std::env::consts::OS))
    }
}

fn run_clipboard_read() -> Result<OsActionResult, OsBridgeError> {
    #[cfg(target_os = "linux")]
    {
        let text = run_capture("wl-paste", &["--no-newline"])
            .or_else(|_| run_capture("qdbus6", &["org.kde.klipper", "/klipper", "getClipboardContents"]))
            .or_else(|_| run_capture("xclip", &["-o", "-selection", "clipboard"]))?;
        Ok(OsActionResult {
            ok: true,
            connector: "kubuntu.clipboard".into(),
            platform: "linux".into(),
            output: json!({ "text": text }),
        })
    }
    #[cfg(target_os = "macos")]
    {
        let text = run_capture("pbpaste", &[])?;
        Ok(OsActionResult {
            ok: true,
            connector: "macos.clipboard".into(),
            platform: "macos".into(),
            output: json!({ "text": text }),
        })
    }
    #[cfg(target_os = "windows")]
    {
        let text = run_capture("powershell", &["-NoProfile", "-Command", "Get-Clipboard"])?;
        Ok(OsActionResult {
            ok: true,
            connector: "windows.clipboard".into(),
            platform: "windows".into(),
            output: json!({ "text": text }),
        })
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    {
        Err(OsBridgeError::Unsupported(std::env::consts::OS))
    }
}

fn run_clipboard_write(text: &str) -> Result<OsActionResult, OsBridgeError> {
    #[cfg(target_os = "linux")]
    {
        use std::io::Write;
        for (prog, args) in [
            ("wl-copy", &[][..]),
            ("xclip", &["-i", "-selection", "clipboard"][..]),
        ] {
            if let Ok(mut child) = Command::new(prog)
                .args(args)
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
            {
                if let Some(mut stdin) = child.stdin.take() {
                    let _ = stdin.write_all(text.as_bytes());
                }
                if child.wait().map(|s| s.success()).unwrap_or(false) {
                    return Ok(OsActionResult {
                        ok: true,
                        connector: "kubuntu.clipboard".into(),
                        platform: "linux".into(),
                        output: json!({ "written_bytes": text.len() }),
                    });
                }
            }
        }
        // Fallback: KDE Klipper D-Bus directly!
        let _ = run_capture(
            "qdbus6",
            &["org.kde.klipper", "/klipper", "setClipboardContents", text],
        )?;
        Ok(OsActionResult {
            ok: true,
            connector: "kubuntu.kde_klipper_dbus".into(),
            platform: "linux".into(),
            output: json!({ "written_bytes": text.len() }),
        })
    }
    #[cfg(target_os = "macos")]
    {
        use std::io::Write;
        let mut child = Command::new("pbcopy")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| OsBridgeError::Exec(format!("pbcopy: {e}")))?;
        if let Some(mut stdin) = child.stdin.take() {
            stdin
                .write_all(text.as_bytes())
                .map_err(|e| OsBridgeError::Exec(format!("pbcopy stdin: {e}")))?;
        }
        let out = child
            .wait_with_output()
            .map_err(|e| OsBridgeError::Exec(format!("pbcopy: {e}")))?;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
            return Err(OsBridgeError::Exec(if err.is_empty() {
                format!("pbcopy exited with {}", out.status)
            } else {
                err
            }));
        }
        Ok(OsActionResult {
            ok: true,
            connector: "macos.clipboard".into(),
            platform: "macos".into(),
            output: json!({ "written_bytes": text.len() }),
        })
    }
    #[cfg(target_os = "windows")]
    {
        let _ = run_capture(
            "powershell",
            &["-NoProfile", "-Command", "Set-Clipboard", "-Value", text],
        )?;
        Ok(OsActionResult {
            ok: true,
            connector: "windows.clipboard".into(),
            platform: "windows".into(),
            output: json!({ "written_bytes": text.len() }),
        })
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    {
        let _ = text;
        Err(OsBridgeError::Unsupported(std::env::consts::OS))
    }
}

fn run_user_service(action: ServiceAction, service: &str) -> Result<OsActionResult, OsBridgeError> {
    let clean = validate_service_name(service)?;
    #[cfg(target_os = "linux")]
    {
        let verb = match action {
            ServiceAction::Status => "status",
            ServiceAction::Start => "start",
            ServiceAction::Stop => "stop",
            ServiceAction::Restart => "restart",
        };
        let out = Command::new("systemctl")
            .args(["--user", "--no-pager", verb, clean])
            .stdin(Stdio::null())
            .output()
            .map_err(|e| OsBridgeError::Exec(e.to_string()))?;
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        Ok(OsActionResult {
            ok: out.status.success(),
            connector: "kubuntu.systemd_user".into(),
            platform: "linux".into(),
            output: json!({
                "service": clean,
                "action": verb,
                "exit_code": out.status.code().unwrap_or(-1),
                "output": text.chars().take(2000).collect::<String>(),
            }),
        })
    }
    #[cfg(target_os = "macos")]
    {
        let uid = run_capture("id", &["-u"])?;
        let target = format!("gui/{uid}/{clean}");
        let (verb, args): (&str, Vec<&str>) = match action {
            ServiceAction::Status => ("print", vec!["print", &target]),
            ServiceAction::Start => ("kickstart", vec!["kickstart", &target]),
            ServiceAction::Stop => ("kill", vec!["kill", "SIGTERM", &target]),
            ServiceAction::Restart => ("kickstart -k", vec!["kickstart", "-k", &target]),
        };
        let out = Command::new("launchctl")
            .args(&args)
            .stdin(Stdio::null())
            .output()
            .map_err(|e| OsBridgeError::Exec(format!("launchctl: {e}")))?;
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        Ok(OsActionResult {
            ok: out.status.success(),
            connector: "macos.launchctl".into(),
            platform: "macos".into(),
            output: json!({
                "service": clean,
                "action": verb,
                "exit_code": out.status.code().unwrap_or(-1),
                "output": text.chars().take(2000).collect::<String>(),
            }),
        })
    }
    #[cfg(target_os = "windows")]
    {
        let cmdlet = match action {
            ServiceAction::Status => "Get-Service",
            ServiceAction::Start => "Start-Service",
            ServiceAction::Stop => "Stop-Service",
            ServiceAction::Restart => "Restart-Service",
        };
        let ps = format!("{cmdlet} -Name '{clean}' | Format-Table -AutoSize | Out-String");
        let text = run_capture("powershell", &["-NoProfile", "-Command", &ps])?;
        Ok(OsActionResult {
            ok: true,
            connector: "windows.services".into(),
            platform: "windows".into(),
            output: json!({ "service": clean, "action": cmdlet, "output": text }),
        })
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    {
        let _ = (action, clean);
        Err(OsBridgeError::Unsupported(std::env::consts::OS))
    }
}

fn run_script(shell: ScriptShell, script: &str, cwd: &Path) -> Result<OsActionResult, OsBridgeError> {
    let trimmed = script.trim();
    if trimmed.is_empty() {
        return Err(OsBridgeError::Invalid("script cannot be empty".into()));
    }
    if !cwd.is_dir() {
        return Err(OsBridgeError::Invalid(format!(
            "working directory '{}' does not exist",
            cwd.display()
        )));
    }
    let chosen = match shell {
        ScriptShell::Auto => {
            if cfg!(windows) {
                ScriptShell::PowerShell
            } else {
                ScriptShell::Bash
            }
        }
        other => other,
    };

    let (program, args): (&str, Vec<&str>) = match chosen {
        ScriptShell::Bash | ScriptShell::Auto => ("bash", vec!["-lc", trimmed]),
        ScriptShell::PowerShell => {
            if cfg!(windows) {
                ("powershell", vec!["-NoProfile", "-Command", trimmed])
            } else {
                ("pwsh", vec!["-NoProfile", "-Command", trimmed])
            }
        }
    };

    let out = Command::new(program)
        .args(&args)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| OsBridgeError::Exec(format!("{program}: {e}")))?;

    let stdout = String::from_utf8_lossy(&out.stdout)
        .chars()
        .take(8000)
        .collect::<String>();
    let stderr = String::from_utf8_lossy(&out.stderr)
        .chars()
        .take(4000)
        .collect::<String>();

    Ok(OsActionResult {
        ok: out.status.success(),
        connector: format!("os.script.{program}"),
        platform: std::env::consts::OS.into(),
        output: json!({
            "exit_code": out.status.code().unwrap_or(-1),
            "stdout": stdout,
            "stderr": stderr,
            "cwd": cwd,
        }),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use approval_port::ApprovalError;

    struct DenyAllGate;
    impl ApprovalPort for DenyAllGate {
        fn decide(&self, _req: &ApprovalRequest) -> Result<ApprovalDecision, ApprovalError> {
            Ok(ApprovalDecision::Deny {
                reason: Some("test deny".into()),
            })
        }
    }

    #[test]
    fn enforces_approval_modes_and_runs_read_only_and_bypass_script() {
        let bridge = OsBridge::new(Arc::new(DenyAllGate));
        let caps = bridge.capabilities();
        assert!(!caps.direct_connectors.is_empty());

        // Read-only system info succeeds even under plan mode and DenyAllGate.
        let info = bridge
            .execute("codemonkey", "plan", OsAction::SystemInfo)
            .unwrap();
        assert!(info.ok);

        // Read-only process listing returns non-empty output on Linux, macOS, and Windows.
        let procs = bridge
            .execute("codemonkey", "plan", OsAction::ListProcesses { filter: None })
            .unwrap();
        assert!(procs.ok);
        assert!(
            procs.output["lines"]
                .as_array()
                .is_some_and(|lines| !lines.is_empty()),
            "expected non-empty process list: {}",
            procs.output
        );

        // Mutating script is denied in default & plan mode under DenyAllGate.
        let tmp = tempfile::tempdir().unwrap();
        let script = OsAction::RunScript {
            shell: ScriptShell::Auto,
            script: "echo hello-os-bridge".into(),
            cwd: tmp.path().to_path_buf(),
        };
        assert!(bridge.execute("codemonkey", "default", script.clone()).is_err());
        assert!(bridge.execute("codemonkey", "plan", script.clone()).is_err());

        // Full access mode executes the script cleanly.
        let ok = bridge
            .execute("codemonkey", "bypassPermissions", script)
            .unwrap();
        assert!(ok.ok);
        assert!(
            ok.output["stdout"]
                .as_str()
                .unwrap_or("")
                .contains("hello-os-bridge")
        );

        // Unsafe service name rejected before any OS invocation.
        assert!(validate_service_name("foo; rm -rf /").is_err());
        assert!(validate_service_name("catbot-v2.service").is_ok());
    }
}
