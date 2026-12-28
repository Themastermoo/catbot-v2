//! Optional per-bot command sandbox routes (`/rpc/v1/sandbox`). Home door only.

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{get, put};
use axum::{Json, Router};
use command_sandbox::SandboxPolicyPatch;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::assembly::AssembledHost;

pub fn home() -> Router<Arc<AssembledHost>> {
    Router::new()
        .route("/rpc/v1/sandbox", get(get_policy).put(put_policy))
        .route("/rpc/v1/sandbox/bots/{bot_id}", put(put_bot_mode))
}

async fn get_policy(
    State(host): State<Arc<AssembledHost>>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let policy = host.command_sandbox.policy().map_err(|_| {
        (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({ "error": "Sandbox settings unavailable" })),
        )
    })?;
    Ok(Json(json!({ "policy": policy })))
}

async fn put_policy(
    State(host): State<Arc<AssembledHost>>,
    Json(patch): Json<SandboxPolicyPatch>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let policy = host.command_sandbox.update_policy(patch).map_err(|e| {
        (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": e.to_string() })),
        )
    })?;
    host.publish(
        "sandbox.changed",
        "command-sandbox",
        json!({ "policy": policy }),
    );
    Ok(Json(json!({ "ok": true, "policy": policy })))
}

#[derive(Deserialize)]
struct BotModeReq {
    mode: String,
}

async fn put_bot_mode(
    State(host): State<Arc<AssembledHost>>,
    Path(bot_id): Path<String>,
    Json(req): Json<BotModeReq>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let policy = host
        .command_sandbox
        .set_bot_mode(&bot_id, &req.mode)
        .map_err(|e| {
            (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": e.to_string() })),
            )
        })?;
    host.publish(
        "sandbox.changed",
        "command-sandbox",
        json!({ "bot_id": bot_id, "mode": req.mode }),
    );
    Ok(Json(json!({ "ok": true, "policy": policy })))
}
