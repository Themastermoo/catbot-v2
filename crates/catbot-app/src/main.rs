#![cfg_attr(all(not(debug_assertions), target_os = "windows"), windows_subsystem = "windows")]
//! Catbot V2 standalone native desktop application (`catbot-v2`).
//!
//! Double-clicking the desktop shortcut or app-menu entry launches:
//! 1. Single-instance check on `127.0.0.1:8797` (focuses existing window if already running),
//! 2. An embedded `catbot-server` loopback host on `127.0.0.1:8798` (falling back cleanly to
//!    `127.0.0.1:0` if `:8798` is already in use, never colliding with Catbot V1 on `:8788`),
//! 3. Optional companion `Catbot-StudioV2` (`studio-engine` on `127.0.0.1:8799`, cleaned up on exit),
//! 4. Native system tray icon (`ksni` StatusNotifierItem on Linux) + desktop notifications,
//! 5. A native `tao` + `wry` desktop window pointed at the embedded Catbot V2 Fences UI.

mod crash;
mod notify;
mod single;
mod tray;

use std::collections::HashMap;
use std::net::{SocketAddr, TcpListener};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread::JoinHandle;
use std::time::Duration;

use catbot_foundation::HostConfig;
use catbot_server::AssembledHost;
use catbot_server::desktop_prefs::DesktopPrefs;
use tao::dpi::LogicalSize;
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy, EventLoopWindowTarget};
use tao::window::{Icon, ResizeDirection, WindowBuilder, WindowId};
use uuid::Uuid;
use wry::{NewWindowResponse, WebViewBuilder};

const APP_TITLE: &str = "Catbot V2";
use catbot_foundation::DEFAULT_LISTEN;
const DEFAULT_STUDIO_ADDR: &str = "127.0.0.1:8799";
const BG_DARK: (u8, u8, u8, u8) = (11, 15, 23, 255);
const ICON_RGBA_64: &[u8] = include_bytes!("../assets/icon/catbot-v2-64.rgba");

#[derive(Debug, Clone)]
pub enum AppEvent {
    ShowWindow,
    OpenChat { bot_id: String, thread_id: Option<String> },
    TogglePets,
    WaitingChanged(usize),
    NewWindow { mode: Option<String>, view: Option<String> },
    WindowDrag(WindowId),
    WindowResize(WindowId, ResizeDirection),
    WindowMinimize(WindowId),
    WindowToggleMaximize(WindowId),
    WindowClose(WindowId),
    PasteClipboardImage(WindowId),
    Quit,
}

struct ManagedWindow {
    window: tao::window::Window,
    webview: wry::WebView,
}

fn build_window_url(base_url: &str, win_key: &str, mode: Option<&str>, view: Option<&str>) -> String {
    let mut url = format!("{base_url}/?win={}", encode_query_part(win_key));
    if let Some(m) = mode.filter(|s| !s.trim().is_empty()) {
        url.push_str("&mode=");
        url.push_str(&encode_query_part(m.trim()));
    }
    if let Some(v) = view.filter(|s| !s.trim().is_empty()) {
        url.push_str("&view=");
        url.push_str(&encode_query_part(v.trim()));
    }
    url
}

fn encode_query_part(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for b in raw.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{:02X}", b));
        }
    }
    out
}

fn spawn_app_window(
    elwt: &EventLoopWindowTarget<AppEvent>,
    proxy: &EventLoopProxy<AppEvent>,
    url: &str,
    title: &str,
    visible: bool,
    enable_devtools: bool,
    #[cfg(target_os = "windows")] web_context: &mut wry::WebContext,
) -> Result<(WindowId, ManagedWindow), Box<dyn std::error::Error + Send + Sync>> {
    let mut window_builder = WindowBuilder::new()
        .with_title(title)
        .with_inner_size(LogicalSize::new(1440.0, 920.0))
        .with_min_inner_size(LogicalSize::new(960.0, 640.0))
        .with_decorations(false)
        .with_background_color(BG_DARK)
        .with_visible(visible);

    if let Ok(icon) = Icon::from_rgba(ICON_RGBA_64.to_vec(), 64, 64) {
        window_builder = window_builder.with_window_icon(Some(icon));
    }

    let window = window_builder.build(elwt)?;
    let wid = window.id();
    let ipc_proxy = proxy.clone();
    #[cfg(target_os = "linux")]
    let (gtk_win_for_ipc, last_press_for_ipc) = {
        use tao::platform::unix::WindowExtUnix;
        let last_press = std::rc::Rc::new(std::cell::Cell::new((0i32, 0i32, 0u32)));
        (window.gtk_window().clone(), last_press)
    };
    #[cfg(target_os = "linux")]
    let last_press_for_hook = last_press_for_ipc.clone();
    #[cfg(target_os = "windows")]
    let builder = WebViewBuilder::new_with_web_context(web_context);
    #[cfg(not(target_os = "windows"))]
    let builder = WebViewBuilder::new();
    let builder = builder
        .with_url(url)
        .with_background_color(BG_DARK)
        .with_devtools(enable_devtools)
        .with_initialization_script(
            "window.__CATBOT_DESKTOP_FRAMELESS__ = true; window.__CATBOT_MULTI_WINDOW__ = true;",
        )
        .with_ipc_handler(move |req| {
            let msg = req.body().as_str();
            #[cfg(target_os = "linux")]
            {
                use gdk::prelude::{DeviceExt, SeatExt};
                use gtk::prelude::{GtkWindowExt, WidgetExt};
                let drag_coords = || {
                    let (rx, ry, ts) = last_press_for_ipc.get();
                    if ts != 0 {
                        (rx, ry, ts)
                    } else if let Some(ptr) = gtk_win_for_ipc
                        .display()
                        .default_seat()
                        .and_then(|s| s.pointer())
                    {
                        let (_, x, y) = ptr.position();
                        (x, y, gtk::current_event_time())
                    } else {
                        (0, 0, gtk::current_event_time())
                    }
                };
                if msg == "win:drag" {
                    let (rx, ry, ts) = drag_coords();
                    gtk_win_for_ipc.begin_move_drag(1, rx, ry, ts);
                    return;
                }
                let linux_edge = match msg {
                    "win:resize:n" => Some(gdk::WindowEdge::North),
                    "win:resize:s" => Some(gdk::WindowEdge::South),
                    "win:resize:e" => Some(gdk::WindowEdge::East),
                    "win:resize:w" => Some(gdk::WindowEdge::West),
                    "win:resize:ne" => Some(gdk::WindowEdge::NorthEast),
                    "win:resize:nw" => Some(gdk::WindowEdge::NorthWest),
                    "win:resize:se" => Some(gdk::WindowEdge::SouthEast),
                    "win:resize:sw" => Some(gdk::WindowEdge::SouthWest),
                    _ => None,
                };
                if let Some(edge) = linux_edge {
                    let (rx, ry, ts) = drag_coords();
                    gtk_win_for_ipc.begin_resize_drag(edge, 1, rx, ry, ts);
                    return;
                }
            }
            let ev = if msg == "win:drag" {
                Some(AppEvent::WindowDrag(wid))
            } else if msg == "win:minimize" {
                Some(AppEvent::WindowMinimize(wid))
            } else if msg == "win:maximize" {
                Some(AppEvent::WindowToggleMaximize(wid))
            } else if msg == "win:close" {
                Some(AppEvent::WindowClose(wid))
            } else if msg == "win:paste-image" {
                Some(AppEvent::PasteClipboardImage(wid))
            } else if msg == "win:new" {
                Some(AppEvent::NewWindow { mode: None, view: None })
            } else if let Some(m) = msg.strip_prefix("win:new:mode:") {
                Some(AppEvent::NewWindow { mode: Some(m.to_string()), view: None })
            } else if let Some(v) = msg.strip_prefix("win:new:view:") {
                Some(AppEvent::NewWindow { mode: None, view: Some(v.to_string()) })
            } else {
                match msg {
                    "win:resize:n" => Some(AppEvent::WindowResize(wid, ResizeDirection::North)),
                    "win:resize:s" => Some(AppEvent::WindowResize(wid, ResizeDirection::South)),
                    "win:resize:e" => Some(AppEvent::WindowResize(wid, ResizeDirection::East)),
                    "win:resize:w" => Some(AppEvent::WindowResize(wid, ResizeDirection::West)),
                    "win:resize:ne" => Some(AppEvent::WindowResize(wid, ResizeDirection::NorthEast)),
                    "win:resize:nw" => Some(AppEvent::WindowResize(wid, ResizeDirection::NorthWest)),
                    "win:resize:se" => Some(AppEvent::WindowResize(wid, ResizeDirection::SouthEast)),
                    "win:resize:sw" => Some(AppEvent::WindowResize(wid, ResizeDirection::SouthWest)),
                    _ => None,
                }
            };
            if let Some(ev) = ev {
                let _ = ipc_proxy.send_event(ev);
            }
        })
        .with_new_window_req_handler(|url, _features| {
            open_external_url(&url);
            NewWindowResponse::Deny
        });

    #[cfg(any(
        target_os = "linux",
        target_os = "dragonfly",
        target_os = "freebsd",
        target_os = "netbsd",
        target_os = "openbsd"
    ))]
    let webview = {
        use tao::platform::unix::WindowExtUnix;
        use wry::WebViewBuilderExtUnix;
        let vbox = window
            .default_vbox()
            .ok_or("missing GTK default vbox for Catbot V2 webview")?;
        let wv = builder.build_gtk(vbox)?;
        #[cfg(target_os = "linux")]
        {
            use gtk::prelude::{ContainerExt, WidgetExt};
            for child in vbox.children() {
                let slot = last_press_for_hook.clone();
                child.connect_button_press_event(move |_, ev| {
                    if ev.button() == 1 {
                        let (rx, ry) = ev.root_coords().unwrap_or((0.0, 0.0));
                        slot.set((rx.round() as i32, ry.round() as i32, ev.time()));
                    }
                    gtk::glib::Propagation::Proceed
                });
            }
        }
        wv
    };

    #[cfg(not(any(
        target_os = "linux",
        target_os = "dragonfly",
        target_os = "freebsd",
        target_os = "netbsd",
        target_os = "openbsd"
    )))]
    let webview = builder.build(&window)?;

    Ok((wid, ManagedWindow { window, webview }))
}

struct EmbeddedServerGuard {
    url: String,
    host: Arc<AssembledHost>,
    shutdown_tx: Option<tokio::sync::oneshot::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl Drop for EmbeddedServerGuard {
    fn drop(&mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

struct StudioProcessGuard {
    child: Option<Child>,
}

impl Drop for StudioProcessGuard {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn parse_loopback_override_url(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim().trim_end_matches('/');
    let rest = trimmed
        .strip_prefix("http://")
        .ok_or_else(|| format!("CATBOT_V2_URL must use http:// on loopback, got {trimmed}"))?;
    let host_port = rest.split('/').next().unwrap_or("");
    let is_loopback = host_port.starts_with("127.0.0.1:")
        || host_port == "127.0.0.1"
        || host_port.starts_with("localhost:")
        || host_port == "localhost"
        || host_port.starts_with("[::1]:")
        || host_port == "[::1]";
    if !is_loopback {
        return Err(format!(
            "refusing non-loopback CATBOT_V2_URL {trimmed} in desktop shell"
        ));
    }
    Ok(trimmed.to_string())
}

fn load_desktop_config() -> Result<HostConfig, Box<dyn std::error::Error + Send + Sync>> {
    let defaults = HostConfig::default();
    let mut cfg = HostConfig::load_or_default(defaults.home_dir)?;
    let preferred: SocketAddr = std::env::var("CATBOT_V2_LISTEN")
        .unwrap_or_else(|_| DEFAULT_LISTEN.to_string())
        .parse()?;
    if !preferred.ip().is_loopback() {
        return Err(format!("refusing non-loopback CATBOT_V2_LISTEN {preferred}").into());
    }
    cfg.listen_addr = preferred;
    Ok(cfg)
}

const DEFAULT_REMOTE_LISTEN: &str = "127.0.0.1:8789";

fn parse_optional_remote_listen()
-> Result<Option<SocketAddr>, Box<dyn std::error::Error + Send + Sync>> {
    match std::env::var("CATBOT_V2_REMOTE_LISTEN") {
        Ok(val) => {
            let trimmed = val.trim();
            if trimmed.is_empty()
                || trimmed.eq_ignore_ascii_case("off")
                || trimmed.eq_ignore_ascii_case("none")
                || trimmed == "0"
            {
                return Ok(None);
            }
            let addr: SocketAddr = trimmed.parse()?;
            if !addr.ip().is_loopback() {
                return Err(format!("refusing non-loopback CATBOT_V2_REMOTE_LISTEN {addr}").into());
            }
            Ok(Some(addr))
        }
        Err(_) => {
            // Auto-enable the paired-device Remote Door on 127.0.0.1:8789 (matching Tailscale Funnel)
            // whenever :8789 is free so the Android companion app connects out of the box.
            let default_addr: SocketAddr = DEFAULT_REMOTE_LISTEN.parse()?;
            if TcpListener::bind(default_addr).is_ok() {
                Ok(Some(default_addr))
            } else {
                Ok(None)
            }
        }
    }
}

fn start_embedded_server(
    cfg: HostConfig,
    remote_listen: Option<SocketAddr>,
    studio_override: Option<(String, String)>,
) -> Result<EmbeddedServerGuard, Box<dyn std::error::Error + Send + Sync>> {
    let (ready_tx, ready_rx) = mpsc::sync_channel::<Result<(SocketAddr, Arc<AssembledHost>), String>>(1);
    let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel::<()>();

    let thread = std::thread::Builder::new()
        .name("catbot-v2-server".into())
        .spawn(move || {
            let rt = match tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
            {
                Ok(rt) => rt,
                Err(err) => {
                    let _ = ready_tx.send(Err(format!("tokio runtime failed: {err}")));
                    return;
                }
            };

            rt.block_on(async move {
                match catbot_server::prepare_embedded_server_with_host(
                    cfg,
                    remote_listen,
                    true,
                    studio_override,
                    shutdown_rx,
                )
                .await
                {
                    Ok((addr, host, serve_fut)) => {
                        let _ = ready_tx.send(Ok((addr, host)));
                        if let Err(err) = serve_fut.await {
                            eprintln!("catbot-v2 embedded server stopped with error: {err}");
                        }
                    }
                    Err(err) => {
                        let _ = ready_tx.send(Err(err.to_string()));
                    }
                }
            });
            // Ensure background automation loops never stall runtime teardown on app close.
            rt.shutdown_timeout(Duration::from_millis(250));
        })?;

    let (addr, host) = ready_rx
        .recv_timeout(Duration::from_secs(15))
        .map_err(|e| format!("timed out waiting for Catbot V2 server boot: {e}"))?
        .map_err(|e| format!("Catbot V2 server failed to start: {e}"))?;

    Ok(EmbeddedServerGuard {
        url: format!("http://{addr}"),
        host,
        shutdown_tx: Some(shutdown_tx),
        thread: Some(thread),
    })
}

fn studio_binary_candidates(exe_path: Option<&Path>, home_env: Option<&str>) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Ok(explicit) = std::env::var("CATBOT_STUDIO_V2_BIN") {
        let trimmed = explicit.trim();
        if !trimmed.is_empty() {
            out.push(PathBuf::from(trimmed));
        }
    }
    if let Some(exe) = exe_path {
        // Repo layout: .../Projects/CatbotV2/target/{release,debug}/catbot-v2
        if let Some(projects_dir) = exe
            .parent()
            .and_then(Path::parent)
            .and_then(Path::parent)
            .and_then(Path::parent)
        {
            out.push(projects_dir.join("Catbot-StudioV2/target/release/studio-engine"));
            out.push(projects_dir.join("Catbot-StudioV2/target/debug/studio-engine"));
        }
    }
    if let Some(home) = home_env {
        let base = PathBuf::from(home).join("Projects/Catbot-StudioV2/target");
        out.push(base.join("release/studio-engine"));
        out.push(base.join("debug/studio-engine"));
    }
    out
}

fn generate_studio_key() -> String {
    format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple())
}

fn pick_studio_listen_addr() -> SocketAddr {
    let preferred: SocketAddr = DEFAULT_STUDIO_ADDR
        .parse()
        .expect("static studio loopback addr");
    if let Ok(listener) = TcpListener::bind(preferred) {
        let addr = listener.local_addr().unwrap_or(preferred);
        drop(listener);
        return addr;
    }
    // Never trust an already-running unkeyed Studio V2 on :8799; claim a fresh loopback port.
    TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0)))
        .and_then(|l| l.local_addr())
        .unwrap_or(preferred)
}

fn hide_console_window(cmd: &mut Command) -> &mut Command {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

fn maybe_spawn_studio(
    home_dir: &Path,
    catbot_url: &str,
    studio_addr: SocketAddr,
    studio_key: &str,
) -> StudioProcessGuard {
    if std::env::var("CATBOT_V2_NO_STUDIO")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false)
    {
        return StudioProcessGuard { child: None };
    }

    let exe = std::env::current_exe().ok();
    let home_env = std::env::var("HOME").ok();
    let Some(bin) = studio_binary_candidates(exe.as_deref(), home_env.as_deref())
        .into_iter()
        .find(|p| p.is_file())
    else {
        return StudioProcessGuard { child: None };
    };

    let studio_data = home_dir.join("studio-v2");
    let _ = std::fs::create_dir_all(&studio_data);

    let mut cmd = Command::new(bin);
    cmd.env("CATBOT_EXPANSION_LISTEN", studio_addr.to_string())
        .env("CATBOT_EXPANSION_DATA", &studio_data)
        .env("CATBOT_EXPANSION_KEY", studio_key)
        .env("CATBOT_URL", catbot_url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let child = hide_console_window(&mut cmd).spawn().ok();

    StudioProcessGuard { child }
}

fn maybe_spawn_pitcrew() -> StudioProcessGuard {
    if std::net::TcpStream::connect_timeout(
        &"127.0.0.1:8802".parse().unwrap(),
        Duration::from_millis(120),
    )
    .is_ok()
    {
        return StudioProcessGuard { child: None };
    }
    let home = std::env::var("HOME").ok();
    let candidates: Vec<PathBuf> = home
        .into_iter()
        .flat_map(|h| {
            let root = PathBuf::from(h).join("Projects/CatbotPitCrew/target");
            [root.join("release/catbot-pitcrew"), root.join("debug/catbot-pitcrew")]
        })
        .collect();
    let Some(bin) = candidates.into_iter().find(|p| p.is_file()) else {
        return StudioProcessGuard { child: None };
    };
    let mut cmd = Command::new(bin);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let child = hide_console_window(&mut cmd).spawn().ok();
    StudioProcessGuard { child }
}

fn open_external_url(url: &str) {
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        return;
    }
    #[cfg(target_os = "linux")]
    let _ = Command::new("xdg-open")
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    #[cfg(target_os = "macos")]
    let _ = Command::new("open").arg(url).spawn();
    #[cfg(target_os = "windows")]
    {
        let mut cmd = Command::new("cmd");
        cmd.args(["/C", "start", "", url])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let _ = hide_console_window(&mut cmd).spawn();
    }
}

fn bring_window_forward(window: &tao::window::Window, focused: &AtomicBool) {
    window.set_visible(true);
    window.set_minimized(false);
    window.set_focus();
    focused.store(true, Ordering::Relaxed);
}

fn main() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    if catbot_server::assembly::run_helper_if_asked() {
        return Ok(());
    }

    let start_hidden = std::env::args().any(|a| a == "--hidden");
    // Single instance: if another Catbot V2 is already running, focus it (unless started --hidden).
    if !start_hidden && single::hand_to_running() {
        return Ok(());
    }

    let cfg = load_desktop_config()?;
    let home_dir = cfg.home_dir.clone();
    crash::install_crash_hook(&home_dir);

    let studio_addr = pick_studio_listen_addr();
    let studio_key = generate_studio_key();
    let studio_url = format!("http://{studio_addr}");

    let mut server_guard: Option<EmbeddedServerGuard> = None;
    let target_url = match std::env::var("CATBOT_V2_URL") {
        Ok(raw) if !raw.trim().is_empty() => parse_loopback_override_url(&raw)?,
        _ => {
            let remote_listen = parse_optional_remote_listen()?;
            let guard = start_embedded_server(
                cfg.clone(),
                remote_listen,
                Some((studio_url, studio_key.clone())),
            )?;
            let url = guard.url.clone();
            server_guard = Some(guard);
            url
        }
    };

    let mut studio_guard = Some(maybe_spawn_studio(
        &home_dir,
        &target_url,
        studio_addr,
        &studio_key,
    ));
    let mut pitcrew_guard = Some(maybe_spawn_pitcrew());

    // Omit GTK application_id so GTK3 Wayland sets xdg_toplevel app_id to the binary name
    // (`catbot-v2`), matching `~/.local/share/applications/catbot-v2.desktop` on KDE Plasma.
    let event_loop = EventLoopBuilder::<AppEvent>::with_user_event().build();
    let proxy = event_loop.create_proxy();

    single::listen(proxy.clone());
    let mut tray_guard = tray::start(home_dir.clone(), ICON_RGBA_64, proxy.clone());

    let focused = Arc::new(AtomicBool::new(!start_hidden));
    if let Some(ref guard) = server_guard {
        notify::watch_host(
            Arc::clone(&guard.host),
            home_dir.clone(),
            Arc::clone(&focused),
            proxy.clone(),
        );
        // Mark this version settled once it has stayed healthy for 20 seconds.
        let settle_host = Arc::clone(&guard.host);
        let _ = std::thread::Builder::new().name("catbot-v2-settle".into()).spawn(move || {
            std::thread::sleep(Duration::from_secs(20));
            let _ = settle_host.update_manager.mark_settled(env!("CARGO_PKG_VERSION"));
        });
    }

    // Only start hidden if a tray icon is actually available to reopen the window.
    let visible_at_start = !(start_hidden && tray_guard.is_some());
    focused.store(visible_at_start, Ordering::Relaxed);

    let enable_devtools = cfg!(debug_assertions)
        || std::env::var("CATBOT_V2_DEVTOOLS")
            .is_ok_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));

    #[cfg(target_os = "windows")]
    let mut web_context = {
        let wv2_dir = home_dir.join("webview2");
        let _ = std::fs::create_dir_all(&wv2_dir);
        wry::WebContext::new(Some(wv2_dir))
    };

    let primary_url = build_window_url(&target_url, "main", None, None);
    let (primary_id, primary_win) = spawn_app_window(
        &event_loop,
        &proxy,
        &primary_url,
        APP_TITLE,
        visible_at_start,
        enable_devtools,
        #[cfg(target_os = "windows")]
        &mut web_context,
    )?;
    let mut windows: HashMap<WindowId, ManagedWindow> = HashMap::new();
    windows.insert(primary_id, primary_win);
    let mut primary_window_id = Some(primary_id);
    let mut next_win_num: u32 = 2;

    let mut hinted_tray_once = false;
    let mut pet_window: Option<tao::window::Window> = None;
    let mut pet_webview: Option<wry::WebView> = None;
    let loop_proxy = proxy.clone();

    event_loop.run(move |event, elwt, control_flow| {
        *control_flow = ControlFlow::Wait;
        let open_pet_stage = |elwt: &tao::event_loop::EventLoopWindowTarget<AppEvent>,
                              pet_window: &mut Option<tao::window::Window>,
                              pet_webview: &mut Option<wry::WebView>,
                              base_url: &str| {
            if pet_window.is_some() {
                return;
            }
            let pw = WindowBuilder::new()
                .with_title("Catbot V2 Pets")
                .with_inner_size(LogicalSize::new(380.0, 140.0))
                .with_decorations(false)
                .with_always_on_top(true)
                .with_transparent(true)
                .with_resizable(false)
                .build(elwt);
            let Ok(pw) = pw else { return; };
            let url = format!("{base_url}/pets/stage");
            let wb = WebViewBuilder::new()
                .with_url(&url)
                .with_transparent(true);
            #[cfg(any(
                target_os = "linux",
                target_os = "dragonfly",
                target_os = "freebsd",
                target_os = "netbsd",
                target_os = "openbsd"
            ))]
            let built = {
                use tao::platform::unix::WindowExtUnix;
                use wry::WebViewBuilderExtUnix;
                pw.default_vbox().and_then(|v| wb.build_gtk(v).ok())
            };
            #[cfg(not(any(
                target_os = "linux",
                target_os = "dragonfly",
                target_os = "freebsd",
                target_os = "netbsd",
                target_os = "openbsd"
            )))]
            let built = wb.build(&pw).ok();
            if let Some(wv) = built {
                *pet_window = Some(pw);
                *pet_webview = Some(wv);
            }
        };

        let shutdown = |tray_guard: &mut Option<tray::TrayGuard>,
                        pet_webview: &mut Option<wry::WebView>,
                        pet_window: &mut Option<tao::window::Window>,
                        windows: &mut HashMap<WindowId, ManagedWindow>,
                        studio_guard: &mut Option<StudioProcessGuard>,
                        pitcrew_guard: &mut Option<StudioProcessGuard>,
                        server_guard: &mut Option<EmbeddedServerGuard>,
                        control_flow: &mut ControlFlow| {
            if let Some(t) = tray_guard {
                t.shutdown();
            }
            drop(tray_guard.take());
            drop(pet_webview.take());
            drop(pet_window.take());
            for mw in windows.values() {
                mw.window.set_visible(false);
            }
            windows.clear();
            drop(studio_guard.take());
            drop(pitcrew_guard.take());
            drop(server_guard.take());
            *control_flow = ControlFlow::Exit;
        };

        let mut close_one = |wid: WindowId,
                             elwt: &EventLoopWindowTarget<AppEvent>,
                             tray_guard: &mut Option<tray::TrayGuard>,
                             pet_webview: &mut Option<wry::WebView>,
                             pet_window: &mut Option<tao::window::Window>,
                             windows: &mut HashMap<WindowId, ManagedWindow>,
                             primary_window_id: &mut Option<WindowId>,
                             studio_guard: &mut Option<StudioProcessGuard>,
                             pitcrew_guard: &mut Option<StudioProcessGuard>,
                             server_guard: &mut Option<EmbeddedServerGuard>,
                             control_flow: &mut ControlFlow| {
            if windows.len() > 1 {
                windows.remove(&wid);
                if *primary_window_id == Some(wid) {
                    *primary_window_id = windows.keys().next().copied();
                }
                return;
            }
            let keep_in_tray = tray_guard.is_some() && DesktopPrefs::load(&home_dir).keep_in_tray;
            if keep_in_tray {
                if let Some(mw) = windows.get(&wid) {
                    mw.window.set_visible(false);
                }
                focused.store(false, Ordering::Relaxed);
                if let Some(sg) = server_guard.as_ref()
                    && sg.host.desktop_pets.prefs().show_when_closed
                    && !sg.host.desktop_pets.list().is_empty()
                {
                    open_pet_stage(elwt, pet_window, pet_webview, &target_url);
                }
                if !hinted_tray_once {
                    hinted_tray_once = true;
                    notify::show_tray_hint();
                }
            } else {
                shutdown(
                    tray_guard,
                    pet_webview,
                    pet_window,
                    windows,
                    studio_guard,
                    pitcrew_guard,
                    server_guard,
                    control_flow,
                );
            }
        };

        match event {
            Event::WindowEvent {
                window_id,
                event: WindowEvent::Focused(is_focused),
                ..
            } if windows.contains_key(&window_id) => {
                if is_focused {
                    primary_window_id = Some(window_id);
                    focused.store(true, Ordering::Relaxed);
                } else {
                    focused.store(windows.values().any(|mw| mw.window.is_focused()), Ordering::Relaxed);
                }
            }
            Event::WindowEvent {
                window_id,
                event: WindowEvent::CloseRequested,
                ..
            } => {
                if pet_window.as_ref().is_some_and(|pw| pw.id() == window_id) {
                    drop(pet_webview.take());
                    drop(pet_window.take());
                    return;
                }
                close_one(
                    window_id,
                    elwt,
                    &mut tray_guard,
                    &mut pet_webview,
                    &mut pet_window,
                    &mut windows,
                    &mut primary_window_id,
                    &mut studio_guard,
                    &mut pitcrew_guard,
                    &mut server_guard,
                    control_flow,
                );
            }
            Event::UserEvent(AppEvent::ShowWindow) => {
                for mw in windows.values() {
                    bring_window_forward(&mw.window, &focused);
                }
            }
            Event::UserEvent(AppEvent::NewWindow { mode, view }) => {
                let win_key = format!("w{next_win_num}");
                next_win_num += 1;
                let url = build_window_url(&target_url, &win_key, mode.as_deref(), view.as_deref());
                let title = match (&mode, &view) {
                    (_, Some(v)) => format!("{APP_TITLE} — {v}"),
                    (Some(m), None) if m.eq_ignore_ascii_case("studio") => format!("{APP_TITLE} — Studio"),
                    (Some(m), None) => format!("{APP_TITLE} — {m}"),
                    _ => format!("{APP_TITLE} ({win_key})"),
                };
                match spawn_app_window(
                    elwt,
                    &loop_proxy,
                    &url,
                    &title,
                    true,
                    enable_devtools,
                    #[cfg(target_os = "windows")]
                    &mut web_context,
                ) {
                    Ok((wid, mw)) => {
                        bring_window_forward(&mw.window, &focused);
                        windows.insert(wid, mw);
                    }
                    Err(err) => {
                        eprintln!("catbot-v2: failed to open new window: {err}");
                    }
                }
            }
            Event::UserEvent(AppEvent::TogglePets) => {
                if pet_window.is_some() {
                    drop(pet_webview.take());
                    drop(pet_window.take());
                } else {
                    open_pet_stage(elwt, &mut pet_window, &mut pet_webview, &target_url);
                }
            }
            Event::UserEvent(AppEvent::OpenChat { bot_id, thread_id }) => {
                let target_id = primary_window_id.or_else(|| windows.keys().next().copied());
                if let Some(wid) = target_id
                    && let Some(mw) = windows.get(&wid)
                {
                    bring_window_forward(&mw.window, &focused);
                    let detail = serde_json::json!({ "bot_id": bot_id, "thread_id": thread_id });
                    let script = format!(
                        "document.dispatchEvent(new CustomEvent('catbot:open-bot', {{ detail: {detail} }}));"
                    );
                    let _ = mw.webview.evaluate_script(&script);
                }
            }
            Event::UserEvent(AppEvent::WaitingChanged(count)) => {
                if let Some(ref t) = tray_guard {
                    t.set_waiting(count);
                }
            }
            Event::UserEvent(AppEvent::WindowDrag(wid)) => {
                if let Some(mw) = windows.get(&wid) {
                    let _ = mw.window.drag_window();
                }
            }
            Event::UserEvent(AppEvent::WindowResize(wid, dir)) => {
                if let Some(mw) = windows.get(&wid) {
                    let _ = mw.window.drag_resize_window(dir);
                }
            }
            Event::UserEvent(AppEvent::WindowMinimize(wid)) => {
                if let Some(mw) = windows.get(&wid) {
                    mw.window.set_minimized(true);
                }
            }
            Event::UserEvent(AppEvent::WindowToggleMaximize(wid)) => {
                if let Some(mw) = windows.get(&wid) {
                    mw.window.set_maximized(!mw.window.is_maximized());
                }
            }
            Event::UserEvent(AppEvent::PasteClipboardImage(wid)) => {
                if let Some(mw) = windows.get(&wid)
                    && let Some(png_bytes) = read_clipboard_image_png()
                {
                    use base64::Engine as _;
                    let b64 = base64::engine::general_purpose::STANDARD.encode(&png_bytes);
                    let name = format!(
                        "screenshot-{}.png",
                        chrono::Local::now().format("%Y%m%d-%H%M%S")
                    );
                    let detail = serde_json::json!({
                        "base64": b64,
                        "mime": "image/png",
                        "name": name,
                    });
                    let script = format!(
                        "document.dispatchEvent(new CustomEvent('catbot:clipboard-image', {{ detail: {detail} }}));"
                    );
                    let _ = mw.webview.evaluate_script(&script);
                }
            }
            Event::UserEvent(AppEvent::WindowClose(wid)) => {
                close_one(
                    wid,
                    elwt,
                    &mut tray_guard,
                    &mut pet_webview,
                    &mut pet_window,
                    &mut windows,
                    &mut primary_window_id,
                    &mut studio_guard,
                    &mut pitcrew_guard,
                    &mut server_guard,
                    control_flow,
                );
            }
            Event::UserEvent(AppEvent::Quit) => {
                shutdown(
                    &mut tray_guard,
                    &mut pet_webview,
                    &mut pet_window,
                    &mut windows,
                    &mut studio_guard,
                    &mut pitcrew_guard,
                    &mut server_guard,
                    control_flow,
                );
            }
            Event::LoopDestroyed => {
                if let Some(ref mut t) = tray_guard {
                    t.shutdown();
                }
                drop(tray_guard.take());
                drop(pet_webview.take());
                drop(pet_window.take());
                windows.clear();
                drop(studio_guard.take());
                drop(pitcrew_guard.take());
                drop(server_guard.take());
            }
            _ => {}
        }
    });
}

#[cfg(target_os = "linux")]
fn read_clipboard_image_png() -> Option<Vec<u8>> {
    let cb = gtk::Clipboard::get(&gdk::SELECTION_CLIPBOARD);
    let pixbuf = cb.wait_for_image()?;
    pixbuf.save_to_bufferv("png", &[]).ok()
}

#[cfg(not(target_os = "linux"))]
fn read_clipboard_image_png() -> Option<Vec<u8>> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_icon_rgba_has_exact_64x64_byte_length() {
        assert_eq!(ICON_RGBA_64.len(), 64 * 64 * 4);
    }

    #[test]
    fn override_url_accepts_loopback_and_rejects_remote() {
        assert_eq!(
            parse_loopback_override_url("http://127.0.0.1:8798/").unwrap(),
            "http://127.0.0.1:8798"
        );
        assert_eq!(
            parse_loopback_override_url("http://localhost:8798").unwrap(),
            "http://localhost:8798"
        );
        assert!(parse_loopback_override_url("http://192.168.1.50:8798").is_err());
        assert!(parse_loopback_override_url("https://example.com").is_err());
    }

    #[test]
    fn studio_binary_candidates_prefer_release_before_debug() {
        let exe = Path::new("/home/user/Projects/CatbotV2/target/release/catbot-v2");
        let list = studio_binary_candidates(Some(exe), Some("/home/user"));
        assert!(list.len() >= 2);
        assert_eq!(
            list[0],
            PathBuf::from("/home/user/Projects/Catbot-StudioV2/target/release/studio-engine")
        );
        assert_eq!(
            list[1],
            PathBuf::from("/home/user/Projects/Catbot-StudioV2/target/debug/studio-engine")
        );
    }
}
