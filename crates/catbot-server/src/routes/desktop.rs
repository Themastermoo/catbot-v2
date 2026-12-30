//! Home-door routes for desktop app preferences (tray, notifications, start at login).

use std::path::Path;
use std::sync::Arc;

use axum::extract::{Path as AxumPath, State};
use axum::http::StatusCode;
use axum::routing::{delete, get};
use axum::{Json, Router};
use catbot_foundation::FoundationEvent;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::team::{Answer, Host, Refused};
use crate::assembly::AssembledHost;
use crate::desktop_prefs::{DesktopPrefs, autostart};

pub fn home() -> Router<Arc<AssembledHost>> {
    Router::new()
        .route("/rpc/v1/desktop/prefs", get(get_prefs).put(put_prefs))
        .merge(saved_view_routes())
}

pub fn remote() -> Router<Arc<AssembledHost>> {
    saved_view_routes()
}

fn saved_view_routes() -> Router<Arc<AssembledHost>> {
    Router::new()
        .route("/rpc/v1/board/views", get(list_views).post(save_view))
        .route("/rpc/v1/board/views/{name}", delete(delete_view))
}

async fn get_prefs(State(host): Host) -> Answer {
    let prefs = DesktopPrefs::load(&host.home_dir);
    Ok(Json(json!({
        "prefs": prefs,
        "start_at_login": autostart::is_on(),
    })))
}

#[derive(Deserialize)]
struct PrefsPatch {
    keep_in_tray: Option<bool>,
    notify_finished: Option<bool>,
    notify_asking: Option<bool>,
    notify_messages: Option<bool>,
    start_at_login: Option<bool>,
}

async fn put_prefs(State(host): Host, Json(patch): Json<PrefsPatch>) -> Answer {
    let mut prefs = DesktopPrefs::load(&host.home_dir);
    if let Some(v) = patch.keep_in_tray {
        prefs.keep_in_tray = v;
    }
    if let Some(v) = patch.notify_finished {
        prefs.notify_finished = v;
    }
    if let Some(v) = patch.notify_asking {
        prefs.notify_asking = v;
    }
    if let Some(v) = patch.notify_messages {
        prefs.notify_messages = v;
    }
    prefs
        .save(&host.home_dir)
        .map_err(|e| Refused(StatusCode::INTERNAL_SERVER_ERROR, format!("Could not save desktop preferences: {e}")))?;

    if let Some(on) = patch.start_at_login {
        autostart::set(on)
            .map_err(|e| Refused(StatusCode::INTERNAL_SERVER_ERROR, format!("Could not update start at login: {e}")))?;
    }

    let start_at_login = autostart::is_on();
    let bus = host.foundation.lock().unwrap().registry.event_bus().clone();
    bus.publish(FoundationEvent {
        topic: "desktop.prefs.changed".into(),
        source_brick: "catbot-desktop".into(),
        payload: json!({ "prefs": prefs, "start_at_login": start_at_login }),
    });

    Ok(Json(json!({
        "prefs": prefs,
        "start_at_login": start_at_login,
    })))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SavedView {
    name: String,
    #[serde(default = "default_mode")]
    mode: String,
    board: Value,
    #[serde(default)]
    updated_at: String,
}

fn default_mode() -> String {
    "catbot".into()
}

fn load_saved_views(home_dir: &Path) -> Vec<SavedView> {
    let path = home_dir.join("saved-views.json");
    std::fs::read_to_string(path)
        .ok()
        .and_then(|raw| serde_json::from_str::<Vec<SavedView>>(&raw).ok())
        .unwrap_or_default()
}

fn write_saved_views(home_dir: &Path, views: &[SavedView]) -> std::io::Result<()> {
    std::fs::create_dir_all(home_dir)?;
    let path = home_dir.join("saved-views.json");
    std::fs::write(path, serde_json::to_vec_pretty(views)?)
}

async fn list_views(State(host): Host) -> Answer {
    let views = load_saved_views(&host.home_dir);
    Ok(Json(json!({ "views": views })))
}

#[derive(Deserialize)]
struct SaveViewReq {
    name: String,
    mode: Option<String>,
    board: Value,
}

async fn save_view(State(host): Host, Json(req): Json<SaveViewReq>) -> Answer {
    let name = req.name.trim().to_string();
    if name.is_empty() || name.len() > 64 {
        return Err(Refused(StatusCode::BAD_REQUEST, "View name must be 1 to 64 characters.".into()));
    }
    let mode = req
        .mode
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("catbot")
        .to_string();
    let mut views = load_saved_views(&host.home_dir);
    views.retain(|v| !v.name.eq_ignore_ascii_case(&name));
    views.insert(
        0,
        SavedView {
            name: name.clone(),
            mode,
            board: req.board,
            updated_at: chrono::Utc::now().to_rfc3339(),
        },
    );
    views.truncate(30);
    write_saved_views(&host.home_dir, &views)
        .map_err(|e| Refused(StatusCode::INTERNAL_SERVER_ERROR, format!("Could not save view: {e}")))?;
    host.publish("board.views.changed", "catbot-desktop", json!({ "saved": name }));
    Ok(Json(json!({ "ok": true, "views": views })))
}

async fn delete_view(State(host): Host, AxumPath(name): AxumPath<String>) -> Answer {
    let target = name.trim();
    let mut views = load_saved_views(&host.home_dir);
    let before = views.len();
    views.retain(|v| !v.name.eq_ignore_ascii_case(target));
    if views.len() != before {
        write_saved_views(&host.home_dir, &views)
            .map_err(|e| Refused(StatusCode::INTERNAL_SERVER_ERROR, format!("Could not delete view: {e}")))?;
        host.publish("board.views.changed", "catbot-desktop", json!({ "deleted": target }));
    }
    Ok(Json(json!({ "ok": true, "views": views })))
}
