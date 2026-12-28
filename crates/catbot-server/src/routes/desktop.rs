//! Home-door routes for desktop app preferences (tray, notifications, start at login).

use std::sync::Arc;

use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::get;
use axum::{Json, Router};
use catbot_foundation::FoundationEvent;
use serde::Deserialize;
use serde_json::json;

use super::team::{Answer, Host, Refused};
use crate::assembly::AssembledHost;
use crate::desktop_prefs::{DesktopPrefs, autostart};

pub fn home() -> Router<Arc<AssembledHost>> {
    Router::new().route("/rpc/v1/desktop/prefs", get(get_prefs).put(put_prefs))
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
