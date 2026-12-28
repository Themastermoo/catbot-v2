//! Updates with rollback and scrubbed crash report routes (`/rpc/v1/updates`, `/rpc/v1/crashes`).
//! Home door only.

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::assembly::AssembledHost;

pub fn home() -> Router<Arc<AssembledHost>> {
    Router::new()
        .route("/rpc/v1/updates", get(get_updates))
        .route("/rpc/v1/updates/snapshot", post(create_snapshot))
        .route("/rpc/v1/updates/rollback", post(rollback_snapshot))
        .route("/rpc/v1/crashes", get(list_crashes).delete(clear_crashes))
        .route("/rpc/v1/crashes/{id}", delete(delete_crash))
}

fn read_crashes(home_dir: &std::path::Path) -> Vec<Value> {
    let dir = home_dir.join("crashes");
    if !dir.is_dir() {
        return Vec::new();
    }
    let mut out = Vec::new();
    if let Ok(rd) = std::fs::read_dir(&dir) {
        for entry in rd.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            if let Ok(raw) = std::fs::read_to_string(&path)
                && let Ok(val) = serde_json::from_str::<Value>(&raw)
            {
                out.push(val);
            }
        }
    }
    out.sort_by(|a, b| {
        b["occurred_at"]
            .as_str()
            .unwrap_or("")
            .cmp(a["occurred_at"].as_str().unwrap_or(""))
    });
    out.truncate(20);
    out
}

async fn get_updates(State(host): State<Arc<AssembledHost>>) -> Json<Value> {
    let snapshots = host.update_manager.list_snapshots();
    let settled = host.update_manager.settled();
    let crashes = read_crashes(&host.home_dir);
    Json(json!({
        "version": env!("CARGO_PKG_VERSION"),
        "os": std::env::consts::OS,
        "arch": std::env::consts::ARCH,
        "settled": settled,
        "snapshots": snapshots,
        "crash_count": crashes.len(),
    }))
}

#[derive(Deserialize, Default)]
struct SnapshotReq {
    #[serde(default)]
    note: String,
}

async fn create_snapshot(
    State(host): State<Arc<AssembledHost>>,
    Json(req): Json<SnapshotReq>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let snap = tokio::task::spawn_blocking(move || {
        let exe = std::env::current_exe().map_err(internal)?;
        let db = host
            .ledger
            .lock()
            .map_err(|_| internal("Database unavailable"))?
            .db_path()
            .map(std::path::Path::to_owned);
        let note = req.note.trim();
        host.update_manager
            .create_snapshot(
                env!("CARGO_PKG_VERSION"),
                Some(&exe),
                db.as_deref(),
                if note.is_empty() {
                    "Manual rollback snapshot"
                } else {
                    note
                },
            )
            .map_err(internal)
    })
    .await
    .map_err(internal)??;
    Ok(Json(json!({ "ok": true, "snapshot": snap })))
}

fn internal(err: impl std::fmt::Display) -> (StatusCode, Json<Value>) {
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        Json(json!({ "error": err.to_string() })),
    )
}

#[derive(Deserialize)]
struct RollbackReq {
    snapshot_id: String,
    #[serde(default)]
    restore_db: bool,
}

async fn rollback_snapshot(
    State(host): State<Arc<AssembledHost>>,
    Json(req): Json<RollbackReq>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    if req.restore_db {
        return Err((
            StatusCode::CONFLICT,
            Json(json!({
                "error": "Quit Catbot V2 and use scripts/go-back.sh to restore a database."
            })),
        ));
    }
    let res = tokio::task::spawn_blocking(move || {
        let exe = std::env::current_exe().map_err(internal)?;
        host.update_manager
            .rollback_to(&req.snapshot_id, Some(&exe), false, None)
            .map_err(|e| {
                (
                    StatusCode::BAD_REQUEST,
                    Json(json!({ "error": e.to_string() })),
                )
            })
    })
    .await
    .map_err(internal)??;
    Ok(Json(json!({ "ok": true, "rollback": res })))
}

async fn list_crashes(State(host): State<Arc<AssembledHost>>) -> Json<Value> {
    Json(json!({ "crashes": read_crashes(&host.home_dir) }))
}

async fn delete_crash(
    State(host): State<Arc<AssembledHost>>,
    Path(id): Path<String>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    if id.contains('/') || id.contains('\\') || id.contains("..") {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Invalid crash id." })),
        ));
    }
    let path = host.home_dir.join("crashes").join(format!("{id}.json"));
    if path.is_file() {
        let _ = std::fs::remove_file(path);
    }
    Ok(Json(json!({ "ok": true, "deleted": id })))
}

async fn clear_crashes(State(host): State<Arc<AssembledHost>>) -> Json<Value> {
    let dir = host.home_dir.join("crashes");
    if let Ok(rd) = std::fs::read_dir(&dir) {
        for entry in rd.flatten() {
            if entry.path().extension().and_then(|e| e.to_str()) == Some("json") {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }
    Json(json!({ "ok": true }))
}
