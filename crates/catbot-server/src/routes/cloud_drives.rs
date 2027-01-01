//! HTTP routes for the `☁ Drives` Fences card (`/rpc/v1/cloud-drives/*`).

use std::sync::Arc;

use asset_bus::AssetKind;
use axum::extract::{DefaultBodyLimit, Path, Query, State};
use axum::http::StatusCode;
use axum::routing::{get, patch, post};
use axum::{Json, Router};
use base64::Engine as _;
use cloud_drives::{AccessMode, ConnectRequest, detect_local_drives};
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::assembly::AssembledHost;

const MAX_UPLOAD_BODY: usize = 140 * 1024 * 1024;

pub fn home() -> Router<Arc<AssembledHost>> {
    shared_routes()
        .route("/rpc/v1/cloud-drives/detect", get(detect))
        .route("/rpc/v1/cloud-drives", post(connect_drive))
        .route("/rpc/v1/cloud-drives/{id}", patch(update_drive).delete(disconnect_drive))
        .route("/rpc/v1/cloud-drives/{id}/oauth/start", post(start_oauth))
}

pub fn remote() -> Router<Arc<AssembledHost>> {
    shared_routes()
}

fn shared_routes() -> Router<Arc<AssembledHost>> {
    Router::new()
        .route("/rpc/v1/cloud-drives", get(list_drives))
        .route("/rpc/v1/cloud-drives/{id}/files", get(list_files))
        .route("/rpc/v1/cloud-drives/{id}/search", get(search_files))
        .route("/rpc/v1/cloud-drives/{id}/read", post(read_file))
        .route("/rpc/v1/cloud-drives/{id}/import", post(import_to_assets))
        .route(
            "/rpc/v1/cloud-drives/{id}/upload",
            post(upload_file).layer(DefaultBodyLimit::max(MAX_UPLOAD_BODY)),
        )
        .route("/rpc/v1/cloud-drives/{id}/mkdir", post(mkdir))
}

fn err_json(code: StatusCode, msg: impl Into<String>) -> (StatusCode, Json<Value>) {
    (code, Json(json!({ "error": msg.into() })))
}

async fn list_drives(State(host): State<Arc<AssembledHost>>) -> Json<Value> {
    let accounts = host.cloud_drives.list_accounts().unwrap_or_default();
    Json(json!({ "drives": accounts }))
}

async fn detect() -> Json<Value> {
    let report = tokio::task::spawn_blocking(detect_local_drives)
        .await
        .unwrap_or(cloud_drives::DetectionReport {
            rclone_installed: false,
            rclone_version: None,
            detected: Vec::new(),
        });
    Json(json!(report))
}

async fn connect_drive(
    State(host): State<Arc<AssembledHost>>,
    Json(req): Json<ConnectRequest>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let acct = host
        .cloud_drives
        .connect(req)
        .map_err(|e| err_json(StatusCode::BAD_REQUEST, e.to_string()))?;
    Ok(Json(json!({ "ok": true, "drive": acct })))
}

#[derive(Deserialize)]
struct UpdateDriveReq {
    access_mode: Option<String>,
    enabled: Option<bool>,
}

async fn update_drive(
    Path(id): Path<Uuid>,
    State(host): State<Arc<AssembledHost>>,
    Json(req): Json<UpdateDriveReq>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let current = host
        .cloud_drives
        .get_account(id)
        .map_err(|e| err_json(StatusCode::NOT_FOUND, e.to_string()))?;
    let mode = req
        .access_mode
        .as_deref()
        .map(AccessMode::parse)
        .unwrap_or(current.access_mode);
    let updated = host
        .cloud_drives
        .update_access(id, mode, req.enabled)
        .map_err(|e| err_json(StatusCode::BAD_REQUEST, e.to_string()))?;
    Ok(Json(json!({ "ok": true, "drive": updated })))
}

async fn disconnect_drive(
    Path(id): Path<Uuid>,
    State(host): State<Arc<AssembledHost>>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let removed = host
        .cloud_drives
        .disconnect(id)
        .map_err(|e| err_json(StatusCode::BAD_REQUEST, e.to_string()))?;
    Ok(Json(json!({ "ok": removed })))
}

async fn start_oauth(
    Path(id): Path<Uuid>,
    State(host): State<Arc<AssembledHost>>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let url = host
        .cloud_drives
        .start_oauth(id)
        .await
        .map_err(|e| err_json(StatusCode::BAD_REQUEST, e.to_string()))?;
    // Best-effort launch in the user's default browser on the host machine.
    let _ = open_url_native(&url);
    Ok(Json(json!({ "ok": true, "authorize_url": url })))
}

fn open_url_native(url: &str) -> std::io::Result<()> {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        std::process::Command::new("cmd")
            .args(["/C", "start", "", url])
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()?;
        Ok(())
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open").arg(url).spawn()?;
        Ok(())
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        std::process::Command::new("xdg-open").arg(url).spawn()?;
        Ok(())
    }
}

#[derive(Deserialize, Default)]
struct ListQuery {
    #[serde(default)]
    path: String,
    limit: Option<usize>,
}

async fn list_files(
    Path(id): Path<Uuid>,
    Query(q): Query<ListQuery>,
    State(host): State<Arc<AssembledHost>>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let entries = host
        .cloud_drives
        .list(id, &q.path, q.limit.unwrap_or(200))
        .await
        .map_err(|e| err_json(StatusCode::BAD_REQUEST, e.to_string()))?;
    Ok(Json(json!({ "path": q.path, "entries": entries })))
}

#[derive(Deserialize)]
struct SearchQuery {
    q: String,
    limit: Option<usize>,
}

async fn search_files(
    Path(id): Path<Uuid>,
    Query(q): Query<SearchQuery>,
    State(host): State<Arc<AssembledHost>>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let entries = host
        .cloud_drives
        .search(id, &q.q, q.limit.unwrap_or(100))
        .await
        .map_err(|e| err_json(StatusCode::BAD_REQUEST, e.to_string()))?;
    Ok(Json(json!({ "query": q.q, "entries": entries })))
}

#[derive(Deserialize)]
struct FileReq {
    file: String,
}

async fn read_file(
    Path(id): Path<Uuid>,
    State(host): State<Arc<AssembledHost>>,
    Json(req): Json<FileReq>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let (name, mime, bytes) = host
        .cloud_drives
        .read_file(id, &req.file)
        .await
        .map_err(|e| err_json(StatusCode::BAD_REQUEST, e.to_string()))?;
    let is_text =
        mime.starts_with("text/") || mime == "application/json" || mime == "application/xml";
    let preview = if is_text {
        String::from_utf8(bytes.clone())
            .ok()
            .map(|s| s.chars().take(16_000).collect::<String>())
    } else {
        None
    };
    Ok(Json(json!({
        "name": name,
        "mime_type": mime,
        "size_bytes": bytes.len(),
        "is_text": preview.is_some(),
        "text": preview,
    })))
}

async fn import_to_assets(
    Path(id): Path<Uuid>,
    State(host): State<Arc<AssembledHost>>,
    Json(req): Json<FileReq>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let (name, mime, bytes) = host
        .cloud_drives
        .read_file(id, &req.file)
        .await
        .map_err(|e| err_json(StatusCode::BAD_REQUEST, e.to_string()))?;
    let kind = if mime.starts_with("image/") {
        AssetKind::Image
    } else {
        AssetKind::Document
    };
    let rec = host
        .connector_host
        .store_asset_bytes(
            "cloud-drives".into(),
            kind,
            name.clone(),
            mime.clone(),
            &bytes,
            None,
        )
        .map_err(|e| err_json(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    host.publish(
        "assets.changed",
        "cloud-drives",
        json!({ "asset_id": rec.asset_id, "filename": rec.filename, "mime_type": mime }),
    );
    Ok(Json(json!({ "ok": true, "asset": rec })))
}

#[derive(Deserialize)]
struct UploadReq {
    #[serde(default)]
    folder: String,
    filename: String,
    base64_data: String,
}

async fn upload_file(
    Path(id): Path<Uuid>,
    State(host): State<Arc<AssembledHost>>,
    Json(req): Json<UploadReq>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(req.base64_data.trim())
        .map_err(|e| err_json(StatusCode::BAD_REQUEST, format!("bad base64: {e}")))?;
    let entry = host
        .cloud_drives
        .upload(id, &req.folder, &req.filename, bytes)
        .await
        .map_err(|e| err_json(StatusCode::BAD_REQUEST, e.to_string()))?;
    Ok(Json(json!({ "ok": true, "entry": entry })))
}

#[derive(Deserialize)]
struct MkdirReq {
    #[serde(default)]
    parent: String,
    name: String,
}

async fn mkdir(
    Path(id): Path<Uuid>,
    State(host): State<Arc<AssembledHost>>,
    Json(req): Json<MkdirReq>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let entry = host
        .cloud_drives
        .mkdir(id, &req.parent, &req.name)
        .await
        .map_err(|e| err_json(StatusCode::BAD_REQUEST, e.to_string()))?;
    Ok(Json(json!({ "ok": true, "entry": entry })))
}
