//! Blender: its connection, and the bots that use it.

use std::sync::Arc;

use axum::extract::State;
use axum::routing::{get, post};
use axum::{Json, Router};
use blender_link::{Blender, Change};
use serde_json::json;

use super::{Answer, Host, Refusal, on};

pub fn home() -> Router<Host> {
    Router::new().route("/rpc/v1/blender", get(view).put(change)).route("/rpc/v1/blender/install", post(install).delete(uninstall))
}

pub fn remote() -> Router<Host> {
    Router::new().route("/rpc/v1/blender", get(view))
}

fn blender(host: &Host) -> Result<&Arc<Blender>, Refusal> {
    on(&host.tools.blender, "Blender")
}

async fn view(State(host): State<Host>) -> Answer {
    Ok(Json(blender(&host)?.view().await))
}

async fn told(host: Host) -> Answer {
    host.tools.changed("blender.changed", "blender-link", json!({}));
    view(State(host)).await
}

async fn change(State(host): State<Host>, Json(body): Json<Change>) -> Answer {
    blender(&host)?.change(body)?;
    told(host).await
}

async fn install(State(host): State<Host>) -> Answer {
    blender(&host)?.install()?;
    told(host).await
}

async fn uninstall(State(host): State<Host>) -> Answer {
    blender(&host)?.uninstall()?;
    told(host).await
}
