//! Catbot V2 loopback host server (`127.0.0.1` only).
//!
//! Exposes typed `/rpc/v1/*` routes and live `/stream/v1/events` SSE backed by `AssembledHost`.

pub mod assembly;
pub mod bot_access;
pub mod bot_tools;
pub mod chat_link;
pub mod engine_link;
pub mod home_door;
pub mod mail_watch;
pub mod routes;
pub mod team_desk;
pub mod team_links;
pub mod tool_wiring;

use std::convert::Infallible;
use std::net::SocketAddr;
use std::path::{Path as FsPath, PathBuf};
use std::sync::Arc;

use asset_bus::AssetKind;
use axum::{
    Json, Router,
    extract::{Path, Query, Request, State},
    http::{HeaderMap, StatusCode, header},
    middleware::{self, Next},
    response::{Html, IntoResponse, Response, sse::{Event, KeepAlive, Sse}},
    routing::{get, post},
};
use base64::Engine as _;
use catbot_foundation::{FoundationEvent, HostConfig};
use chat_hub::{BotProfile, BotTeam};
use chrono::Utc;
use computer_drive::{DriveScope, DriveTargetKind, probe_desktop_environment};
use futures_util::stream::{self, Stream};
use infer_port::InferencePort;
use local_infer::LocalSlotConfig;
use project_port::{DocStandardProfile, OwnerRef, ProjectRecord, ProjectWorkspacePort};
use remote_door::PairedDevice;
use serde::Deserialize;
use serde_json::{Value, json};
use stage_port::WorkspaceLayout;
use uuid::Uuid;
use voice_port::{PointerHint, VoiceUtterance};

pub use assembly::AssembledHost;

pub fn build_router(host: Arc<AssembledHost>) -> Router {
    Router::new()
        .route("/", get(ui_index))
        .route("/assets/{*path}", get(ui_asset))
        .route("/api/health", get(health))
        .route("/api/bricks", get(bricks))
        .route("/rpc/v1/gpus", get(list_gpus))
        .route("/rpc/v1/infer/slots", get(list_infer_slots).post(register_infer_slot))
        .route("/rpc/v1/infer/discover", post(discover_infer_slots))
        .route("/rpc/v1/engines", get(list_engines))
        .route("/rpc/v1/engines/{id}/key", post(set_engine_key))
        .route("/rpc/v1/engines/{id}/key/clear", post(clear_engine_key))
        .route("/rpc/v1/os/capabilities", get(os_capabilities))
        .route("/rpc/v1/os/execute", post(os_execute_action))
        .route("/rpc/v1/tools", get(list_bot_tools))
        .route("/rpc/v1/bots", get(list_bots).post(upsert_bot))
        .route("/rpc/v1/chief", get(get_chief_bot).put(put_chief_bot))
        .route("/rpc/v1/teams", get(list_bot_teams).post(upsert_bot_team))
        .route("/rpc/v1/teams/{id}/members", post(assign_bot_team_member))
        .route("/rpc/v1/bots/import-v1", post(import_v1_bots))
        .route("/rpc/v1/bots/import-v1-history", post(import_v1_history))
        .route("/rpc/v1/bots/{id}/threads", get(list_bot_threads).post(create_bot_thread))
        .route("/rpc/v1/threads/{id}/messages", get(list_thread_messages))
        .route("/rpc/v1/projects", get(list_projects).post(save_project))
        .route("/rpc/v1/projects/folder", get(list_projects_folder))
        .route("/rpc/v1/projects/{id}/owners", post(set_project_owner))
        .route(
            "/rpc/v1/projects/{id}/tasks",
            get(list_project_tasks).post(create_project_task),
        )
        .route("/rpc/v1/memory/search", get(search_memory))
        .route("/rpc/v1/memory/map", get(memory_map))
        .route("/rpc/v1/expansions", get(list_expansions))
        .route("/rpc/v1/expansions/register", post(register_expansion))
        .route("/rpc/v1/expansions/{id}/revoke", post(revoke_expansion))
        .route("/rpc/v1/assets", get(list_assets))
        .route("/rpc/v1/assets/{id}/blob", get(get_asset_blob))
        .route("/rpc/v1/studio/health", get(studio_health))
        .route("/rpc/v1/studio/produce", post(studio_produce))
        .route("/api/from-expansion/gpu/lease", post(expansion_acquire_gpu))
        .route("/api/from-expansion/gpu/release", post(expansion_release_gpu))
        .route("/rpc/v1/drive/status", get(drive_status))
        .route("/rpc/v1/drive/targets", get(drive_targets))
        .route("/rpc/v1/drive/frame", get(drive_capture_frame))
        .route("/rpc/v1/drive/start", post(drive_start))
        .route("/rpc/v1/drive/halt", post(drive_halt))
        .route("/rpc/v1/drive/steer", post(drive_steer))
        .route("/rpc/v1/drive/blocked-apps", post(drive_add_blocked_app))
        .route("/rpc/v1/voice/status", get(voice_status))
        .route("/rpc/v1/voice/settings", get(get_voice_settings).put(put_voice_settings))
        .route("/rpc/v1/voice/speak", post(voice_speak))
        .route("/rpc/v1/voice/transcribe", post(voice_transcribe))
        .route("/rpc/v1/voice/interrupt", post(voice_interrupt))
        .route("/rpc/v1/voice/chunk-preview", post(voice_chunk_preview))
        .route("/rpc/v1/devices", get(list_devices))
        .route("/rpc/v1/devices/pairing", post(create_pairing_code))
        .route("/rpc/v1/devices/pair", post(exchange_pairing))
        .route("/rpc/v1/devices/{id}/unpair", post(unpair_device))
        .route("/rpc/v1/audit", get(recent_audit))
        .route("/rpc/v1/layout", get(get_layout).put(put_layout))
        .route("/rpc/v1/board", get(get_board_layout).put(put_board_layout))
        .route("/stream/v1/events", get(event_stream))
        .merge(routes::home())
        .with_state(host)
        .layer(middleware::from_fn(home_door::guard))
}

/// Builds the paired-device Remote Door router (designed for `127.0.0.1:8789` behind Tailscale Funnel).
///
/// Every `/api/*`, `/rpc/v1/*`, and `/stream/v1/events` route requires a valid active paired device
/// bearer key (`Authorization: Bearer <key>`, `x-catbot-device-key`, or `?k=<key>` on SSE).
/// Home-only routes (`POST /rpc/v1/devices/pairing`, expansion token registration) are NOT exposed.
pub fn build_remote_router(host: Arc<AssembledHost>) -> Router {
    let protected = Router::new()
        .route("/api/health", get(health))
        .route("/api/bricks", get(bricks))
        .route("/rpc/v1/gpus", get(list_gpus))
        .route("/rpc/v1/infer/slots", get(list_infer_slots))
        .route("/rpc/v1/engines", get(list_engines))
        .route("/rpc/v1/tools", get(list_bot_tools))
        .route("/rpc/v1/bots", get(list_bots))
        .route("/rpc/v1/chief", get(get_chief_bot).put(put_chief_bot))
        .route("/rpc/v1/teams", get(list_bot_teams))
        .route("/rpc/v1/bots/{id}/threads", get(list_bot_threads).post(create_bot_thread))
        .route("/rpc/v1/threads/{id}/messages", get(list_thread_messages))
        .route("/rpc/v1/projects", get(list_projects).post(save_project))
        .route("/rpc/v1/projects/folder", get(list_projects_folder))
        .route("/rpc/v1/projects/{id}/owners", post(set_project_owner))
        .route(
            "/rpc/v1/projects/{id}/tasks",
            get(list_project_tasks).post(create_project_task),
        )
        .route("/rpc/v1/memory/search", get(search_memory))
        .route("/rpc/v1/memory/map", get(memory_map))
        .route("/rpc/v1/assets", get(list_assets))
        .route("/rpc/v1/assets/{id}/blob", get(get_asset_blob))
        .route("/rpc/v1/studio/health", get(studio_health))
        .route("/rpc/v1/studio/produce", post(studio_produce))
        .route("/rpc/v1/drive/status", get(drive_status))
        .route("/rpc/v1/drive/targets", get(drive_targets))
        .route("/rpc/v1/drive/frame", get(drive_capture_frame))
        .route("/rpc/v1/drive/halt", post(drive_halt))
        .route("/rpc/v1/drive/steer", post(drive_steer))
        .route("/rpc/v1/voice/status", get(voice_status))
        .route("/rpc/v1/voice/speak", post(voice_speak))
        .route("/rpc/v1/voice/transcribe", post(voice_transcribe))
        .route("/rpc/v1/voice/interrupt", post(voice_interrupt))
        .route("/rpc/v1/voice/chunk-preview", post(voice_chunk_preview))
        .route("/rpc/v1/devices", get(list_devices))
        .route("/rpc/v1/audit", get(recent_audit))
        .route("/rpc/v1/layout", get(get_layout).put(put_layout))
        .route("/rpc/v1/board", get(get_board_layout).put(put_board_layout))
        .route("/stream/v1/events", get(event_stream))
        .merge(routes::remote())
        .route_layer(middleware::from_fn_with_state(
            Arc::clone(&host),
            require_remote_bearer,
        ));

    Router::new()
        .route("/", get(ui_index))
        .route("/assets/{*path}", get(ui_asset))
        .route("/remote/health", get(remote_health))
        .route("/rpc/v1/devices/pair", post(exchange_pairing))
        .merge(routes::public())
        .merge(routes::remote_open())
        .merge(protected)
        .with_state(host)
}

fn extract_remote_bearer(headers: &HeaderMap, query: Option<&str>, allow_query_k: bool) -> Option<String> {
    if let Some(auth) = headers.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok())
        && let Some(token) = auth.strip_prefix("Bearer ").or_else(|| auth.strip_prefix("bearer "))
    {
        let t = token.trim();
        if !t.is_empty() {
            return Some(t.to_string());
        }
    }
    if let Some(tok) = headers.get("x-catbot-device-key").and_then(|v| v.to_str().ok()) {
        let t = tok.trim();
        if !t.is_empty() {
            return Some(t.to_string());
        }
    }
    if allow_query_k
        && let Some(q) = query
    {
        for pair in q.split('&') {
            if let Some(v) = pair.strip_prefix("k=")
                && !v.trim().is_empty()
            {
                return Some(v.trim().to_string());
            }
        }
    }
    None
}

async fn require_remote_bearer(
    State(host): State<Arc<AssembledHost>>,
    mut req: Request,
    next: Next,
) -> Result<Response, StatusCode> {
    let allow_query_k = req.uri().path() == "/stream/v1/events";
    let token = extract_remote_bearer(req.headers(), req.uri().query(), allow_query_k)
        .ok_or(StatusCode::UNAUTHORIZED)?;
    let device = host
        .remote_door
        .verify_bearer(&token)
        .map_err(|_| StatusCode::UNAUTHORIZED)?;
    req.extensions_mut().insert(device);
    Ok(next.run(req).await)
}

async fn remote_health() -> Json<Value> {
    Json(json!({ "ok": true, "door": "remote", "version": env!("CARGO_PKG_VERSION") }))
}

fn check_origin_or_remote(
    headers: &HeaderMap,
    host: &AssembledHost,
) -> Result<Option<PairedDevice>, StatusCode> {
    if let Some(tok) = extract_remote_bearer(headers, None, false) {
        let dev = host
            .remote_door
            .verify_bearer(&tok)
            .map_err(|_| StatusCode::UNAUTHORIZED)?;
        return Ok(Some(dev));
    }
    check_loopback_origin(headers)?;
    Ok(None)
}

fn parse_operation_id(headers: &HeaderMap) -> Option<Uuid> {
    headers
        .get("x-catbot-operation-id")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| Uuid::parse_str(s.trim()).ok())
}

fn check_loopback_origin(headers: &HeaderMap) -> Result<(), StatusCode> {
    if let Some(origin) = headers.get("origin").and_then(|v| v.to_str().ok()) {
        let allowed = origin.starts_with("http://127.0.0.1:")
            || origin.starts_with("http://localhost:")
            || origin == "http://127.0.0.1"
            || origin == "http://localhost";
        if !allowed {
            return Err(StatusCode::FORBIDDEN);
        }
    }
    Ok(())
}

/// The page. Never kept by a browser, so it always points at this version's files.
async fn ui_index() -> impl IntoResponse {
    (
        [
            (header::CACHE_CONTROL, "no-store"),
            (header::CONTENT_SECURITY_POLICY, catbot_ui::PAGE_CSP),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            (header::REFERRER_POLICY, "no-referrer"),
        ],
        Html(catbot_ui::index()),
    )
}

async fn ui_asset(Path(path): Path<String>) -> Response {
    match catbot_ui::asset(&path) {
        Some(file) => (
            [
                (header::CONTENT_TYPE, file.content_type),
                (header::CACHE_CONTROL, file.cache_control),
                (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            ],
            file.bytes,
        )
            .into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn health(State(host): State<Arc<AssembledHost>>) -> Json<Value> {
    let bricks = host
        .foundation
        .lock()
        .unwrap()
        .registry
        .manifests()
        .len();
    let revisions = host
        .ledger
        .lock()
        .unwrap()
        .applied_revisions()
        .map(|v| v.len())
        .unwrap_or(0);
    Json(json!({
        "ok": true,
        "version": env!("CARGO_PKG_VERSION"),
        "bricks": bricks,
        "sqlRevisions": revisions,
    }))
}

async fn bricks(State(host): State<Arc<AssembledHost>>) -> Json<Value> {
    let list: Vec<Value> = host
        .foundation
        .lock()
        .unwrap()
        .registry
        .manifests()
        .into_iter()
        .map(|(m, st)| {
            json!({
                "id": m.id,
                "version": m.version,
                "required": m.required,
                "provides": m.provides,
                "requires": m.requires,
                "state": st,
            })
        })
        .collect();
    Json(json!({ "bricks": list }))
}

async fn list_gpus(State(host): State<Arc<AssembledHost>>) -> Json<Value> {
    let devices = host.gpu_broker.devices();
    let leases = host.gpu_broker.active_leases();
    Json(json!({ "devices": devices, "leases": leases }))
}

async fn list_infer_slots(State(host): State<Arc<AssembledHost>>) -> Json<Value> {
    host.look_for_local_models().await;
    let slots = host.local_infer.registered_configs();
    Json(json!({ "slots": slots }))
}

async fn register_infer_slot(
    headers: HeaderMap,
    State(host): State<Arc<AssembledHost>>,
    Json(cfg): Json<LocalSlotConfig>,
) -> Result<Json<Value>, (StatusCode, String)> {
    check_loopback_origin(&headers).map_err(|s| (s, "forbidden origin".into()))?;
    host.local_infer
        .register_slot(cfg.clone())
        .map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
    Ok(Json(json!({ "slot": cfg })))
}

#[derive(Deserialize, Default)]
struct DiscoverBody {
    #[serde(default)]
    endpoint: Option<String>,
}

async fn discover_infer_slots(
    headers: HeaderMap,
    State(host): State<Arc<AssembledHost>>,
    body: Option<Json<DiscoverBody>>,
) -> Result<Json<Value>, (StatusCode, String)> {
    check_loopback_origin(&headers).map_err(|s| (s, "forbidden origin".into()))?;
    let endpoint = body
        .and_then(|b| b.0.endpoint)
        .unwrap_or_else(|| "http://127.0.0.1:11434".into());
    let discovered = host
        .local_infer
        .discover_ollama_slots(&endpoint)
        .await
        .map_err(|e| (StatusCode::BAD_GATEWAY, e.to_string()))?;
    let all = host.local_infer.registered_configs();
    Ok(Json(json!({
        "discovered": discovered.len(),
        "endpoint": endpoint,
        "slots": all
    })))
}

async fn list_bots(
    State(host): State<Arc<AssembledHost>>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let bots = host
        .chat_hub
        .list_bots()
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(json!({ "bots": bots })))
}

async fn upsert_bot(
    headers: HeaderMap,
    State(host): State<Arc<AssembledHost>>,
    Json(mut bot): Json<BotProfile>,
) -> Result<Json<Value>, (StatusCode, String)> {
    check_loopback_origin(&headers).map_err(|s| (s, "forbidden origin".into()))?;
    bot.v2_customized = true;
    let before = host.chat_hub.get_bot(&bot.bot_id).ok();
    let saved = host
        .chat_hub
        .upsert_bot(bot)
        .map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
    if let Some(before) = before {
        host.bot_access.renamed(&before, &saved);
    }
    Ok(Json(json!({ "bot": saved })))
}

async fn list_engines(State(host): State<Arc<AssembledHost>>) -> Json<Value> {
    host.look_for_local_models().await;
    let local_models: Vec<String> = host
        .local_infer
        .list_slots()
        .await
        .unwrap_or_default()
        .into_iter()
        .map(|s| s.model_name)
        .collect();
    let engines = host.engine_hub.list_engines(&local_models);
    Json(json!({ "engines": engines }))
}

#[derive(Deserialize)]
struct SetEngineKeyBody {
    key: String,
}

async fn set_engine_key(
    headers: HeaderMap,
    Path(id): Path<String>,
    State(host): State<Arc<AssembledHost>>,
    Json(body): Json<SetEngineKeyBody>,
) -> Result<Json<Value>, (StatusCode, String)> {
    check_loopback_origin(&headers).map_err(|s| (s, "forbidden origin".into()))?;
    let last4 = host
        .engine_hub
        .set_api_key(&id, &body.key)
        .map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
    Ok(Json(json!({ "ok": true, "engine_id": id, "key_last4": last4 })))
}

async fn clear_engine_key(
    headers: HeaderMap,
    Path(id): Path<String>,
    State(host): State<Arc<AssembledHost>>,
) -> Result<Json<Value>, (StatusCode, String)> {
    check_loopback_origin(&headers).map_err(|s| (s, "forbidden origin".into()))?;
    host.engine_hub
        .clear_api_key(&id)
        .map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
    Ok(Json(json!({ "ok": true, "engine_id": id })))
}

async fn os_capabilities(State(host): State<Arc<AssembledHost>>) -> Json<Value> {
    Json(json!({ "capabilities": host.os_bridge.capabilities() }))
}

#[derive(Deserialize)]
struct OsExecuteBody {
    #[serde(default = "default_os_bot")]
    bot_id: String,
    action: os_bridge::OsAction,
}

fn default_os_bot() -> String {
    "codemonkey".to_string()
}

async fn os_execute_action(
    headers: HeaderMap,
    State(host): State<Arc<AssembledHost>>,
    Json(body): Json<OsExecuteBody>,
) -> Result<Json<Value>, (StatusCode, String)> {
    check_loopback_origin(&headers).map_err(|s| (s, "forbidden origin".into()))?;
    let approval_mode = host
        .chat_hub
        .get_bot(&body.bot_id)
        .map(|b| b.approval_mode)
        .unwrap_or_else(|_| "default".into());
    let res = host
        .os_bridge
        .execute(&body.bot_id, &approval_mode, body.action)
        .map_err(|e| (StatusCode::FORBIDDEN, e.to_string()))?;
    Ok(Json(json!({ "result": res })))
}

async fn list_bot_tools(State(host): State<Arc<AssembledHost>>) -> Json<Value> {
    Json(json!({ "tools": host.tools_for_page().await }))
}

async fn list_bot_teams(
    State(host): State<Arc<AssembledHost>>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let teams = host
        .chat_hub
        .list_teams()
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(json!({ "teams": teams })))
}

#[derive(Deserialize)]
struct UpsertBotTeamBody {
    #[serde(default)]
    team_id: String,
    name: String,
    #[serde(default)]
    chief_bot_id: Option<String>,
    #[serde(default)]
    color: String,
    #[serde(default)]
    instructions: String,
    #[serde(default)]
    sort_order: i64,
}

async fn upsert_bot_team(
    headers: HeaderMap,
    State(host): State<Arc<AssembledHost>>,
    Json(body): Json<UpsertBotTeamBody>,
) -> Result<Json<Value>, (StatusCode, String)> {
    check_loopback_origin(&headers).map_err(|s| (s, "forbidden origin".into()))?;
    let saved = host
        .chat_hub
        .upsert_team(BotTeam {
            team_id: body.team_id,
            name: body.name,
            chief_bot_id: body.chief_bot_id,
            color: body.color,
            instructions: body.instructions,
            sort_order: body.sort_order,
            members: Vec::new(),
            updated_at: Utc::now(),
        })
        .map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
    Ok(Json(json!({ "team": saved })))
}

#[derive(Deserialize)]
struct AssignTeamMemberBody {
    bot_id: String,
    #[serde(default = "default_true_flag")]
    assigned: bool,
}

fn default_true_flag() -> bool {
    true
}

async fn assign_bot_team_member(
    headers: HeaderMap,
    State(host): State<Arc<AssembledHost>>,
    Path(team_id): Path<String>,
    Json(body): Json<AssignTeamMemberBody>,
) -> Result<Json<Value>, (StatusCode, String)> {
    check_loopback_origin(&headers).map_err(|s| (s, "forbidden origin".into()))?;
    let target = if body.assigned {
        Some(team_id.as_str())
    } else {
        None
    };
    host.chat_hub
        .set_bot_team(&body.bot_id, target)
        .map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
    Ok(Json(json!({ "ok": true, "team_id": team_id, "bot_id": body.bot_id, "assigned": body.assigned })))
}

#[derive(Deserialize, Default)]
struct ImportV1Body {
    #[serde(default)]
    v1_db_path: Option<PathBuf>,
}

async fn import_v1_bots(
    headers: HeaderMap,
    State(host): State<Arc<AssembledHost>>,
    body: Option<Json<ImportV1Body>>,
) -> Result<Json<Value>, (StatusCode, String)> {
    check_loopback_origin(&headers).map_err(|s| (s, "forbidden origin".into()))?;
    let path = body
        .and_then(|b| b.0.v1_db_path)
        .unwrap_or_else(|| {
            let home = std::env::var("HOME").unwrap_or_else(|_| ".".into());
            PathBuf::from(home).join(".local/share/catbot/catbot.db")
        });
    let summary = host
        .chat_hub
        .import_v1_bots(&path)
        .map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
    Ok(Json(json!({ "summary": summary })))
}

#[derive(Deserialize, Default)]
struct ImportV1HistoryBody {
    #[serde(default)]
    v1_db_path: Option<PathBuf>,
    #[serde(default)]
    max_messages_per_thread: Option<usize>,
}

async fn import_v1_history(
    headers: HeaderMap,
    State(host): State<Arc<AssembledHost>>,
    body: Option<Json<ImportV1HistoryBody>>,
) -> Result<Json<Value>, (StatusCode, String)> {
    check_loopback_origin(&headers).map_err(|s| (s, "forbidden origin".into()))?;
    let home = std::env::var("HOME").unwrap_or_else(|_| ".".into());
    let default_dir = PathBuf::from(home).join(".local/share/catbot");
    let v1_db = body
        .as_ref()
        .and_then(|b| b.0.v1_db_path.clone())
        .unwrap_or_else(|| default_dir.join("catbot.db"));
    let v1_data_dir = v1_db
        .parent()
        .map(FsPath::to_path_buf)
        .unwrap_or(default_dir);
    let max_msgs = body.and_then(|b| b.0.max_messages_per_thread);

    let summary = host
        .chat_hub
        .import_v1_history(&v1_db, &v1_data_dir, max_msgs, |info, bytes| {
            let kind = if info.mime.starts_with("image/") {
                AssetKind::Image
            } else if info.mime.starts_with("audio/") {
                AssetKind::Audio
            } else if info.mime.starts_with("video/") {
                AssetKind::Video
            } else {
                AssetKind::Document
            };
            let safe_name = sanitize_asset_filename(&info.name);
            host.connector_host
                .store_asset_bytes(
                    format!("v1:{}", info.bot_id),
                    kind,
                    safe_name,
                    info.mime.clone(),
                    bytes,
                    None,
                )
                .ok()
                .map(|rec| rec.asset_id.to_string())
        })
        .map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;

    Ok(Json(json!({ "summary": summary })))
}

fn sanitize_asset_filename(name: &str) -> String {
    let base = FsPath::new(name)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("attachment.bin");
    let clean: String = base
        .chars()
        .filter(|c| !matches!(c, '/' | '\\' | '\0'))
        .collect();
    if clean.is_empty() || clean == "." || clean == ".." {
        "attachment.bin".into()
    } else {
        clean
    }
}

async fn list_bot_threads(
    Path(id): Path<String>,
    State(host): State<Arc<AssembledHost>>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let _ = host
        .chat_hub
        .ensure_default_thread(&id)
        .map_err(|e| (StatusCode::NOT_FOUND, e.to_string()))?;
    let threads = host
        .chat_hub
        .list_threads(&id)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(json!({ "threads": threads })))
}

#[derive(Deserialize)]
struct CreateThreadBody {
    title: String,
}

async fn create_bot_thread(
    headers: HeaderMap,
    Path(id): Path<String>,
    State(host): State<Arc<AssembledHost>>,
    Json(body): Json<CreateThreadBody>,
) -> Result<Json<Value>, (StatusCode, String)> {
    check_loopback_origin(&headers).map_err(|s| (s, "forbidden origin".into()))?;
    let thread = host
        .chat_hub
        .create_thread(&id, body.title)
        .map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
    Ok(Json(json!({ "thread": thread })))
}

async fn list_thread_messages(
    Path(id): Path<Uuid>,
    State(host): State<Arc<AssembledHost>>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let messages = host
        .chat_hub
        .list_messages(id, 100)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(json!({ "messages": messages })))
}

async fn list_projects(State(host): State<Arc<AssembledHost>>) -> Result<Json<Value>, StatusCode> {
    let projects = host
        .project_hub
        .list_projects()
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    Ok(Json(json!({ "projects": projects })))
}

fn is_excluded_project_dir_name(name: &str) -> bool {
    if name.starts_with('.') {
        return true;
    }
    let lower = name.to_ascii_lowercase();
    lower.ends_with("-key")
        || lower.ends_with("-keys")
        || lower.contains("android-key")
        || lower.contains("signing-key")
}

/// Purely read-only scan of immediate subdirectories in `projects_dir`, merged with saved
/// `ProjectRecord`s. Never creates or modifies any file on disk, and strictly excludes hidden
/// folders and signing-key directories.
pub fn scan_projects_folder(projects_dir: &FsPath, saved: &[ProjectRecord]) -> Vec<Value> {
    use std::collections::{HashMap, HashSet};

    let saved_by_path: HashMap<PathBuf, &ProjectRecord> = saved
        .iter()
        .map(|p| (p.root_path.clone(), p))
        .collect();
    let mut seen_paths: HashSet<PathBuf> = HashSet::new();
    let mut entries: Vec<(bool, String, Value)> = Vec::new();

    if let Ok(read_dir) = std::fs::read_dir(projects_dir) {
        for dir_entry in read_dir.flatten() {
            let path = dir_entry.path();
            if !dir_entry.file_type().is_ok_and(|t| t.is_dir()) {
                continue;
            }
            let Some(raw_name) = dir_entry.file_name().to_str().map(str::to_string) else {
                continue;
            };
            if is_excluded_project_dir_name(&raw_name) {
                continue;
            }
            seen_paths.insert(path.clone());
            if let Some(rec) = saved_by_path.get(&path) {
                entries.push((
                    true,
                    rec.name.to_ascii_lowercase(),
                    json!({
                        "name": rec.name,
                        "root_path": rec.root_path,
                        "saved": true,
                        "project": rec,
                    }),
                ));
            } else {
                entries.push((
                    false,
                    raw_name.to_ascii_lowercase(),
                    json!({
                        "name": raw_name,
                        "root_path": path,
                        "saved": false,
                        "project": Value::Null,
                    }),
                ));
            }
        }
    }

    // Also include saved projects whose root_path lives outside `projects_dir`.
    for rec in saved {
        if !seen_paths.contains(&rec.root_path) {
            entries.push((
                true,
                rec.name.to_ascii_lowercase(),
                json!({
                    "name": rec.name,
                    "root_path": rec.root_path,
                    "saved": true,
                    "project": rec,
                }),
            ));
        }
    }

    entries.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    entries.into_iter().map(|(_, _, v)| v).collect()
}

async fn list_projects_folder(
    State(host): State<Arc<AssembledHost>>,
) -> Result<Json<Value>, StatusCode> {
    let saved = host
        .project_hub
        .list_projects()
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    let entries = scan_projects_folder(&host.projects_dir, &saved);
    Ok(Json(json!({
        "projects_dir": host.projects_dir,
        "entries": entries,
    })))
}

#[derive(Deserialize)]
struct SaveProjectBody {
    name: String,
    root_path: PathBuf,
    #[serde(default)]
    doc_standard: Option<DocStandardProfile>,
}

async fn save_project(
    headers: HeaderMap,
    State(host): State<Arc<AssembledHost>>,
    Json(body): Json<SaveProjectBody>,
) -> Result<Json<Value>, (StatusCode, String)> {
    check_loopback_origin(&headers).map_err(|s| (s, "forbidden origin".into()))?;
    let rec = host
        .project_hub
        .save_project(
            body.name,
            body.root_path,
            body.doc_standard.unwrap_or_default(),
        )
        .map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;

    // Index the project's docs automatically into its own memory bank.
    let bank_id = format!("project:{}", rec.project_id);
    let _ = host.memory_index.register_bank(
        &bank_id,
        &memory_index::BankScope::GlobalReadOnly,
        &rec.root_path,
    );
    let _ = host.memory_index.index_directory(&bank_id, &rec.root_path);

    host.foundation
        .lock()
        .unwrap()
        .registry
        .event_bus()
        .publish(FoundationEvent {
            topic: "project.saved".into(),
            source_brick: "project-hub".into(),
            payload: json!({ "project_id": rec.project_id, "name": rec.name }),
        });

    Ok(Json(json!({ "project": rec })))
}

#[derive(Deserialize)]
struct SetOwnerBody {
    owner: OwnerRef,
    assigned: bool,
}

async fn set_project_owner(
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    State(host): State<Arc<AssembledHost>>,
    Json(body): Json<SetOwnerBody>,
) -> Result<Json<Value>, (StatusCode, String)> {
    check_loopback_origin(&headers).map_err(|s| (s, "forbidden origin".into()))?;
    let rec = host
        .project_hub
        .set_owner(id, body.owner, body.assigned)
        .map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
    Ok(Json(json!({ "project": rec })))
}

async fn list_project_tasks(
    Path(id): Path<Uuid>,
    State(host): State<Arc<AssembledHost>>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let tasks = host
        .project_hub
        .list_tasks(id)
        .map_err(|e| (StatusCode::NOT_FOUND, e.to_string()))?;
    Ok(Json(json!({ "tasks": tasks })))
}

#[derive(Deserialize)]
struct CreateTaskBody {
    title: String,
    #[serde(default)]
    assigned_bot: Option<String>,
}

async fn create_project_task(
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    State(host): State<Arc<AssembledHost>>,
    Json(body): Json<CreateTaskBody>,
) -> Result<Json<Value>, (StatusCode, String)> {
    check_loopback_origin(&headers).map_err(|s| (s, "forbidden origin".into()))?;
    let task = host
        .project_hub
        .create_task(id, body.title, body.assigned_bot)
        .map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
    Ok(Json(json!({ "task": task })))
}

#[derive(Deserialize)]
struct SearchMemoryQuery {
    bot_id: String,
    q: String,
    #[serde(default)]
    limit: Option<usize>,
}

async fn search_memory(
    Query(q): Query<SearchMemoryQuery>,
    State(host): State<Arc<AssembledHost>>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let hits = host
        .memory_index
        .search(&host.memory_access(&q.bot_id), &q.q, q.limit.unwrap_or(10))
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(json!({ "hits": hits })))
}

#[derive(Deserialize)]
struct MapQuery {
    bank_id: String,
}

async fn memory_map(
    Query(q): Query<MapQuery>,
    State(host): State<Arc<AssembledHost>>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let folders = host
        .memory_index
        .folder_map(&q.bank_id)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(json!({ "folders": folders })))
}

async fn recent_audit(State(host): State<Arc<AssembledHost>>) -> Json<Value> {
    let entries = host.approval_gate.recent_audit(50);
    Json(json!({ "entries": entries }))
}

async fn list_expansions(State(host): State<Arc<AssembledHost>>) -> Json<Value> {
    Json(json!({ "expansions": host.connector_host.list_expansions() }))
}

#[derive(Deserialize)]
struct RegisterExpansionBody {
    manifest_toml: String,
}

async fn register_expansion(
    headers: HeaderMap,
    State(host): State<Arc<AssembledHost>>,
    Json(body): Json<RegisterExpansionBody>,
) -> Result<Json<Value>, (StatusCode, String)> {
    check_loopback_origin(&headers).map_err(|s| (s, "forbidden origin".into()))?;
    let (exp, token) = host
        .connector_host
        .register_manifest(&body.manifest_toml)
        .map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
    Ok(Json(json!({ "expansion": exp, "token": token })))
}

async fn revoke_expansion(
    headers: HeaderMap,
    Path(id): Path<String>,
    State(host): State<Arc<AssembledHost>>,
) -> Result<Json<Value>, (StatusCode, String)> {
    check_loopback_origin(&headers).map_err(|s| (s, "forbidden origin".into()))?;
    let revoked = host.connector_host.revoke_expansion(&id);
    Ok(Json(json!({ "revoked": revoked })))
}

async fn list_assets(State(host): State<Arc<AssembledHost>>) -> Json<Value> {
    Json(json!({ "assets": host.connector_host.list_assets(100) }))
}

async fn get_asset_blob(
    Path(id): Path<Uuid>,
    State(host): State<Arc<AssembledHost>>,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    let (rec, bytes) = host
        .connector_host
        .read_asset_bytes(id)
        .map_err(|e| (StatusCode::NOT_FOUND, e.to_string()))?;
    let mime = header::HeaderValue::from_str(&rec.mime_type)
        .unwrap_or_else(|_| header::HeaderValue::from_static("application/octet-stream"));
    Ok((
        [
            (header::CONTENT_TYPE, mime),
            (header::X_CONTENT_TYPE_OPTIONS, header::HeaderValue::from_static("nosniff")),
            (header::CONTENT_SECURITY_POLICY, header::HeaderValue::from_static(asset_policy(&rec.mime_type))),
        ],
        bytes,
    ))
}

/// A stored file can come from a bot, a mail or a website. Opened by its own address, it must not
/// run script as Catbot's page. A PDF is shown by the browser's own viewer, which a sandbox blocks.
fn asset_policy(mime: &str) -> &'static str {
    let kind = mime.split(';').next().unwrap_or_default().trim();
    if kind.eq_ignore_ascii_case("application/pdf") {
        "default-src 'none'; object-src 'self'; style-src 'unsafe-inline'"
    } else {
        "sandbox; default-src 'none'; img-src data:; media-src 'self'; style-src 'unsafe-inline'"
    }
}

async fn studio_health(State(host): State<Arc<AssembledHost>>) -> Json<Value> {
    let base = host.studio_endpoint.lock().unwrap().clone();
    let key = host.studio_key.lock().unwrap().clone();
    let Some(key) = key else {
        return Json(json!({
            "online": false,
            "endpoint": base,
            "error": "Studio V2 expansion key not configured (fail-closed)"
        }));
    };
    let url = format!("{}/health", base.trim_end_matches('/'));
    let req = host
        .http_client
        .get(&url)
        .header(catbot_connector_sdk::protocol::KEY_HEADER, key)
        .timeout(std::time::Duration::from_secs(3));
    match req.send().await {
        Ok(resp) if resp.status().is_success() => {
            let body: Value = resp.json().await.unwrap_or(Value::Null);
            Json(json!({ "online": true, "endpoint": base, "studio": body }))
        }
        Ok(resp) => Json(json!({
            "online": false,
            "endpoint": base,
            "error": format!("HTTP {}", resp.status())
        })),
        Err(e) => Json(json!({
            "online": false,
            "endpoint": base,
            "error": e.to_string()
        })),
    }
}

#[derive(Deserialize)]
struct StudioProduceBody {
    title: Option<String>,
    prompt_goal: String,
    #[serde(default)]
    style_notes: Option<String>,
    #[serde(default)]
    max_iterations: Option<u32>,
    #[serde(default)]
    min_pass_score: Option<u8>,
}

async fn studio_produce(
    headers: HeaderMap,
    State(host): State<Arc<AssembledHost>>,
    Json(body): Json<StudioProduceBody>,
) -> Result<Json<Value>, (StatusCode, String)> {
    check_loopback_origin(&headers).map_err(|s| (s, "forbidden origin".into()))?;
    let base = host.studio_endpoint.lock().unwrap().clone();
    let Some(key) = host.studio_key.lock().unwrap().clone() else {
        return Err((
            StatusCode::UNAUTHORIZED,
            "Studio V2 expansion key not configured (refusing unkeyed Studio V2)".into(),
        ));
    };
    let url = format!("{}/tools/produce_concept", base.trim_end_matches('/'));

    let req = host
        .http_client
        .post(&url)
        .header(catbot_connector_sdk::protocol::KEY_HEADER, key)
        .timeout(std::time::Duration::from_secs(300))
        .json(&json!({
            "title": body.title.unwrap_or_else(|| "Concept Art Run".into()),
            "prompt_goal": body.prompt_goal,
            "style_notes": body.style_notes.unwrap_or_else(|| "cinematic lighting, high detail".into()),
            "max_iterations": body.max_iterations.unwrap_or(1).clamp(1, 6),
            "min_pass_score": body.min_pass_score.unwrap_or(82)
        }));

    let resp = req
        .send()
        .await
        .map_err(|e| (StatusCode::BAD_GATEWAY, format!("Studio V2 unreachable at {url}: {e}")))?;
    if !resp.status().is_success() {
        let status = resp.status();
        let txt = resp.text().await.unwrap_or_default();
        return Err((StatusCode::BAD_GATEWAY, format!("Studio V2 HTTP {status}: {txt}")));
    }

    let mut payload: Value = resp
        .json()
        .await
        .map_err(|e| (StatusCode::BAD_GATEWAY, e.to_string()))?;

    // Store returned finalist PNGs into Catbot V2's SHA-256 verified Asset Bus so UI can display them.
    let mut stored_assets = Vec::new();
    if let Some(images) = payload["finalist_images_b64"].as_array() {
        for (idx, item) in images.iter().enumerate() {
            if let Some(b64) = item["png_base64"].as_str()
                && let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(b64)
            {
                let fname = item["filename"]
                    .as_str()
                    .unwrap_or("studio_concept.png")
                    .to_string();
                let safe_name = if fname.ends_with(".png") {
                    fname
                } else {
                    format!("studio_concept_{}.png", idx + 1)
                };
                if let Ok(rec) = host.connector_host.store_asset_bytes(
                    "studio".into(),
                    AssetKind::Image,
                    safe_name,
                    "image/png".into(),
                    &bytes,
                    None,
                ) {
                    stored_assets.push(json!({
                        "asset_id": rec.asset_id,
                        "filename": rec.filename,
                        "size_bytes": rec.size_bytes,
                        "sha256_hex": rec.sha256_hex,
                        "url": format!("/rpc/v1/assets/{}/blob", rec.asset_id),
                        "score": item["score"]
                    }));
                }
            }
        }
    }
    if let Some(obj) = payload.as_object_mut() {
        obj.remove("finalist_images_b64");
        obj.insert("stored_assets".into(), Value::Array(stored_assets));
    }

    host.foundation
        .lock()
        .unwrap()
        .registry
        .event_bus()
        .publish(FoundationEvent {
            topic: "studio.produced".into(),
            source_brick: "connector-host".into(),
            payload: json!({ "ok": true }),
        });

    Ok(Json(payload))
}

#[derive(Deserialize)]
struct ExpansionGpuLeaseBody {
    purpose: String,
    #[serde(default)]
    preferred_gpu_id: Option<String>,
    vram_mb: u64,
    #[serde(default)]
    exclusive: bool,
}

async fn expansion_acquire_gpu(
    headers: HeaderMap,
    State(host): State<Arc<AssembledHost>>,
    Json(body): Json<ExpansionGpuLeaseBody>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let tok = headers
        .get(catbot_connector_sdk::protocol::TOKEN_HEADER)
        .and_then(|v| v.to_str().ok())
        .ok_or((StatusCode::UNAUTHORIZED, "missing expansion token".into()))?;
    let grant = host
        .connector_host
        .acquire_gpu_lease(
            tok,
            body.purpose,
            body.preferred_gpu_id,
            body.vram_mb,
            body.exclusive,
        )
        .map_err(|e| (StatusCode::FORBIDDEN, e.to_string()))?;
    Ok(Json(json!({ "lease": grant })))
}

#[derive(Deserialize)]
struct ExpansionGpuReleaseBody {
    lease_id: Uuid,
}

async fn expansion_release_gpu(
    headers: HeaderMap,
    State(host): State<Arc<AssembledHost>>,
    Json(body): Json<ExpansionGpuReleaseBody>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let tok = headers
        .get(catbot_connector_sdk::protocol::TOKEN_HEADER)
        .and_then(|v| v.to_str().ok())
        .ok_or((StatusCode::UNAUTHORIZED, "missing expansion token".into()))?;
    host.connector_host
        .release_gpu_lease(tok, body.lease_id)
        .map_err(|e| (StatusCode::FORBIDDEN, e.to_string()))?;
    Ok(Json(json!({ "ok": true })))
}

async fn drive_status(State(host): State<Arc<AssembledHost>>) -> Json<Value> {
    Json(json!({
        "hud": host.computer_drive.hud_state(),
        "blocked_apps": host.computer_drive.blocked_apps(),
        "environment": probe_desktop_environment(),
    }))
}

async fn drive_targets() -> Json<Value> {
    let docker = drive_targets::DockerVirtualDesktopTarget::new(
        drive_targets::DockerSandboxConfig::default(),
    )
    .ok()
    .map(|t| {
        json!({
            "kind": "virtual_desktop",
            "docker_available": t.is_docker_available(),
            "container_state": format!("{:?}", t.container_state()),
        })
    });
    let kde = drive_targets::KdeWaylandLiveTarget::new();
    let displays = kde.display_geometries().unwrap_or_default();
    Json(json!({
        "docker_sandbox": docker,
        "kde_wayland_live": {
            "kind": "live_desktop",
            "read_only": true,
            "displays": displays,
        }
    }))
}

async fn drive_capture_frame(
    State(host): State<Arc<AssembledHost>>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let preview = {
        let mut buf = host.drive_frame_buffer.lock().unwrap();
        buf.capture_via(&host.computer_drive, host.kde_target.as_ref())
    };
    match preview {
        Ok(p) => Ok(Json(json!({ "frame": p }))),
        Err(computer_drive::DriveError::NoActiveSession) => Err((
            StatusCode::CONFLICT,
            "no active Local Skydive session — start a session first".into(),
        )),
        Err(computer_drive::DriveError::Halted(why)) => {
            Err((StatusCode::CONFLICT, format!("halted by kill switch: {why}")))
        }
        Err(computer_drive::DriveError::BlockedApp(app)) => Err((
            StatusCode::FORBIDDEN,
            format!("blocked sensitive app '{app}' — capture refused"),
        )),
        Err(e) => Err((StatusCode::BAD_GATEWAY, e.to_string())),
    }
}

async fn voice_status(State(host): State<Arc<AssembledHost>>) -> Json<Value> {
    let inventory = host.voice_paths.probe_inventory();
    let settings = {
        let guard = host.ledger.lock().unwrap();
        voice_engine::VoiceStore::load_settings(&guard).ok()
    };
    Json(json!({
        "inventory": inventory,
        "settings": settings,
        "playback_state": format!("{:?}", host.voice_engine.playback_state()),
    }))
}

async fn get_voice_settings(State(host): State<Arc<AssembledHost>>) -> Result<Json<Value>, (StatusCode, String)> {
    let guard = host.ledger.lock().unwrap();
    let settings = voice_engine::VoiceStore::load_settings(&guard)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(json!({ "settings": settings })))
}

async fn put_voice_settings(
    headers: HeaderMap,
    State(host): State<Arc<AssembledHost>>,
    Json(settings): Json<voice_engine::VoiceSettings>,
) -> Result<Json<Value>, (StatusCode, String)> {
    check_origin_or_remote(&headers, &host).map_err(|s| (s, "unauthorized or forbidden".into()))?;
    let saved = {
        let mut guard = host.ledger.lock().unwrap();
        voice_engine::VoiceStore::save_settings(&mut guard, &settings)
            .map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
        let _ = host.voice_engine.sync_from_ledger(&guard);
        voice_engine::VoiceStore::load_settings(&guard)
            .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
    };
    Ok(Json(json!({ "settings": saved })))
}

#[derive(Deserialize)]
struct VoiceSpeakBody {
    text: String,
    #[serde(default)]
    bot_id: Option<String>,
    #[serde(default)]
    voice_id: Option<String>,
    #[serde(default = "default_true")]
    interrupt: bool,
}

fn default_true() -> bool {
    true
}

async fn voice_speak(
    headers: HeaderMap,
    State(host): State<Arc<AssembledHost>>,
    Json(body): Json<VoiceSpeakBody>,
) -> Result<Json<Value>, (StatusCode, String)> {
    check_origin_or_remote(&headers, &host).map_err(|s| (s, "unauthorized or forbidden".into()))?;
    let chunks = host
        .voice_engine
        .speak_streamed(
            &body.text,
            body.bot_id.as_deref(),
            body.voice_id.as_deref(),
            body.interrupt,
            |_| {},
        )
        .await
        .map_err(|e| (StatusCode::BAD_GATEWAY, e.to_string()))?;
    let encoded: Vec<Value> = chunks
        .into_iter()
        .map(|c| {
            json!({
                "index": c.index,
                "text": c.text,
                "mime_type": c.mime_type,
                "audio_base64": base64::engine::general_purpose::STANDARD.encode(&c.audio),
                "bytes": c.audio.len(),
            })
        })
        .collect();
    Ok(Json(json!({ "chunks": encoded })))
}

#[derive(Deserialize)]
struct VoiceTranscribeBody {
    wav_base64: String,
    #[serde(default)]
    source: Option<String>,
    #[serde(default)]
    pointer: Option<PointerHint>,
}

async fn voice_transcribe(
    headers: HeaderMap,
    State(host): State<Arc<AssembledHost>>,
    Json(body): Json<VoiceTranscribeBody>,
) -> Result<Json<Value>, (StatusCode, String)> {
    check_origin_or_remote(&headers, &host).map_err(|s| (s, "unauthorized or forbidden".into()))?;
    let wav = base64::engine::general_purpose::STANDARD
        .decode(body.wav_base64.trim())
        .map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid base64 wav: {e}")))?;
    let utt = host
        .voice_engine
        .capture_utterance(
            &wav,
            body.source.unwrap_or_else(|| "ui-mic".into()),
            body.pointer,
        )
        .await
        .map_err(|e| (StatusCode::BAD_GATEWAY, e.to_string()))?;
    Ok(Json(json!({ "utterance": utt })))
}

async fn voice_interrupt(
    headers: HeaderMap,
    State(host): State<Arc<AssembledHost>>,
) -> Result<Json<Value>, (StatusCode, String)> {
    check_origin_or_remote(&headers, &host).map_err(|s| (s, "unauthorized or forbidden".into()))?;
    host.voice_engine.interrupt();
    Ok(Json(json!({ "interrupted": true })))
}

#[derive(Deserialize)]
struct ChunkPreviewBody {
    text: String,
}

async fn voice_chunk_preview(
    State(host): State<Arc<AssembledHost>>,
    Json(body): Json<ChunkPreviewBody>,
) -> Json<Value> {
    let opts = host.voice_engine.chunk_options();
    let cancel = std::sync::atomic::AtomicBool::new(false);
    let res = voice_engine::split_speakable_chunks(&body.text, &opts, &cancel);
    Json(json!({ "chunks": res.chunks, "cancelled": res.cancelled }))
}

#[derive(Deserialize)]
struct DriveStartBody {
    bot_id: String,
    target: DriveTargetKind,
    scope: DriveScope,
    intent: String,
}

async fn drive_start(
    headers: HeaderMap,
    State(host): State<Arc<AssembledHost>>,
    Json(body): Json<DriveStartBody>,
) -> Result<Json<Value>, (StatusCode, String)> {
    check_loopback_origin(&headers).map_err(|s| (s, "forbidden origin".into()))?;
    let session_id = host
        .computer_drive
        .start_session(body.bot_id, body.target, body.scope, body.intent);
    let hud = host.computer_drive.hud_state();
    host.foundation
        .lock()
        .unwrap()
        .registry
        .event_bus()
        .publish(FoundationEvent {
            topic: "drive.hud".into(),
            source_brick: "computer-drive".into(),
            payload: json!(hud),
        });
    Ok(Json(json!({ "session_id": session_id, "hud": hud })))
}

#[derive(Deserialize)]
struct DriveHaltBody {
    #[serde(default)]
    reason: Option<String>,
}

async fn drive_halt(
    headers: HeaderMap,
    State(host): State<Arc<AssembledHost>>,
    Json(body): Json<DriveHaltBody>,
) -> Result<Json<Value>, (StatusCode, String)> {
    check_loopback_origin(&headers).map_err(|s| (s, "forbidden origin".into()))?;
    host.computer_drive
        .halt_now(body.reason.unwrap_or_else(|| "User Kill Switch".into()));
    let hud = host.computer_drive.hud_state();
    host.foundation
        .lock()
        .unwrap()
        .registry
        .event_bus()
        .publish(FoundationEvent {
            topic: "drive.hud".into(),
            source_brick: "computer-drive".into(),
            payload: json!(hud),
        });
    Ok(Json(json!({ "hud": hud })))
}

#[derive(Deserialize)]
struct DriveSteerBody {
    text: String,
    #[serde(default)]
    source: Option<String>,
    #[serde(default)]
    pointer: Option<PointerHint>,
}

async fn drive_steer(
    headers: HeaderMap,
    State(host): State<Arc<AssembledHost>>,
    Json(body): Json<DriveSteerBody>,
) -> Result<Json<Value>, (StatusCode, String)> {
    check_loopback_origin(&headers).map_err(|s| (s, "forbidden origin".into()))?;
    host.computer_drive
        .steer(VoiceUtterance {
            utterance_id: Uuid::new_v4(),
            text: body.text,
            source: body.source.unwrap_or_else(|| "ui-steer".into()),
            pointer: body.pointer,
            captured_at: Utc::now(),
        })
        .map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
    Ok(Json(json!({ "hud": host.computer_drive.hud_state() })))
}

#[derive(Deserialize)]
struct BlockedAppBody {
    pattern: String,
}

async fn drive_add_blocked_app(
    headers: HeaderMap,
    State(host): State<Arc<AssembledHost>>,
    Json(body): Json<BlockedAppBody>,
) -> Result<Json<Value>, (StatusCode, String)> {
    check_loopback_origin(&headers).map_err(|s| (s, "forbidden origin".into()))?;
    host.computer_drive.add_blocked_app(&body.pattern);
    Ok(Json(json!({ "blocked_apps": host.computer_drive.blocked_apps() })))
}

async fn list_devices(State(host): State<Arc<AssembledHost>>) -> Json<Value> {
    Json(json!({ "devices": host.remote_door.list_devices() }))
}

async fn create_pairing_code(
    headers: HeaderMap,
    State(host): State<Arc<AssembledHost>>,
) -> Result<Json<Value>, (StatusCode, String)> {
    check_loopback_origin(&headers).map_err(|s| (s, "forbidden origin".into()))?;
    let code = host
        .remote_door
        .create_pairing_code()
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(json!({ "pairing": code })))
}

#[derive(Deserialize)]
struct ExchangePairingBody {
    code: String,
    name: String,
}

async fn exchange_pairing(
    State(host): State<Arc<AssembledHost>>,
    Json(body): Json<ExchangePairingBody>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let (device, key) = host
        .remote_door
        .exchange_pairing_code(&body.code, &body.name)
        .map_err(|e| (StatusCode::UNAUTHORIZED, e.to_string()))?;
    Ok(Json(json!({ "device": device, "key": key })))
}

async fn unpair_device(
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    State(host): State<Arc<AssembledHost>>,
) -> Result<Json<Value>, (StatusCode, String)> {
    check_loopback_origin(&headers).map_err(|s| (s, "forbidden origin".into()))?;
    let unpaired = host.remote_door.unpair_device(id);
    Ok(Json(json!({ "unpaired": unpaired })))
}

async fn get_chief_bot(State(host): State<Arc<AssembledHost>>) -> Json<Value> {
    Json(json!({ "chief_bot_id": host.get_chief_bot_id() }))
}

#[derive(Deserialize)]
struct SetChiefBotBody {
    #[serde(default)]
    bot_id: Option<String>,
}

async fn put_chief_bot(
    headers: HeaderMap,
    State(host): State<Arc<AssembledHost>>,
    Json(body): Json<SetChiefBotBody>,
) -> Result<Json<Value>, (StatusCode, String)> {
    check_origin_or_remote(&headers, &host).map_err(|s| (s, "unauthorized or forbidden".into()))?;
    let chief = host
        .set_chief_bot_id(body.bot_id)
        .map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({ "chief_bot_id": chief })))
}

async fn get_layout(State(host): State<Arc<AssembledHost>>) -> Json<Value> {
    let layout = host.layout.lock().unwrap().clone();
    Json(json!({ "layout": layout }))
}

async fn put_layout(
    headers: HeaderMap,
    State(host): State<Arc<AssembledHost>>,
    Json(layout): Json<WorkspaceLayout>,
) -> Result<Json<Value>, (StatusCode, String)> {
    check_loopback_origin(&headers).map_err(|s| (s, "forbidden origin".into()))?;
    host.save_layout(layout.clone())
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(Json(json!({ "layout": layout })))
}

async fn get_board_layout(State(host): State<Arc<AssembledHost>>) -> Json<Value> {
    Json(json!({ "board": host.get_board_layout() }))
}

async fn put_board_layout(
    headers: HeaderMap,
    State(host): State<Arc<AssembledHost>>,
    Json(board): Json<Value>,
) -> Result<Json<Value>, (StatusCode, String)> {
    check_origin_or_remote(&headers, &host).map_err(|s| (s, "unauthorized or forbidden".into()))?;
    host.save_board_layout(&board)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(Json(json!({ "board": board })))
}

async fn event_stream(
    State(host): State<Arc<AssembledHost>>,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let rx = host
        .foundation
        .lock()
        .unwrap()
        .registry
        .event_bus()
        .subscribe();

    let s = stream::unfold(rx, |mut rx| async move {
        // Too slow: some events are lost, perhaps the end of a turn. Ending the stream makes the
        // page connect again, and a page that connects reads how things stand.
        let ev = rx.recv().await.ok()?;
        let data = serde_json::to_string(&ev).unwrap_or_else(|_| "{}".into());
        Some((Ok(Event::default().event(ev.topic).data(data)), rx))
    });

    Sse::new(s).keep_alive(KeepAlive::default())
}

/// Serves Catbot V2 strictly on loopback (`127.0.0.1`), with an optional paired-device Remote Door
/// listener (e.g. `127.0.0.1:8789` behind Tailscale Funnel).
pub async fn serve(
    config: HostConfig,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    serve_with_remote(config, None).await
}

pub async fn serve_with_remote(
    config: HostConfig,
    remote_listen: Option<SocketAddr>,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    config.validate()?;
    if let Some(remote_addr) = remote_listen
        && !remote_addr.ip().is_loopback()
    {
        return Err(format!("refusing non-loopback remote door address {remote_addr}").into());
    }
    let listen: SocketAddr = config.listen_addr;
    // The addresses first: a second Catbot stops here, before it takes up the first one's work.
    let home_listener = tokio::net::TcpListener::bind(listen).await?;
    let remote_listener = match remote_listen {
        Some(remote_addr) => Some(tokio::net::TcpListener::bind(remote_addr).await?),
        None => None,
    };
    let host = AssembledHost::boot(config, false, None)?;
    host.start();
    let home_app = build_router(Arc::clone(&host));

    if let Some(remote_listener) = remote_listener {
        let remote_app = build_remote_router(Arc::clone(&host));
        let home_fut = async move { axum::serve(home_listener, home_app).await };
        let remote_fut = async move { axum::serve(remote_listener, remote_app).await };
        tokio::try_join!(home_fut, remote_fut)?;
    } else {
        axum::serve(home_listener, home_app).await?;
    }
    host.close_chat().await;
    host.shutdown()?;
    Ok(())
}

/// Binds Catbot V2 loopback listener(s) immediately, boots `AssembledHost`, starts the background
/// automation runner, and returns `(actual_home_addr, server_future)` wired to `shutdown_rx`.
///
/// When `allow_ephemeral_fallback` is true and `config.listen_addr` is already occupied, binds
/// `127.0.0.1:0` so standalone desktop launches never collide with an existing CLI session.
pub async fn prepare_embedded_server(
    mut config: HostConfig,
    remote_listen: Option<SocketAddr>,
    allow_ephemeral_fallback: bool,
    studio_override: Option<(String, String)>,
    shutdown_rx: tokio::sync::oneshot::Receiver<()>,
) -> Result<
    (
        SocketAddr,
        impl std::future::Future<Output = Result<(), Box<dyn std::error::Error + Send + Sync>>>,
    ),
    Box<dyn std::error::Error + Send + Sync>,
> {
    config.validate()?;
    if let Some(remote_addr) = remote_listen
        && !remote_addr.ip().is_loopback()
    {
        return Err(format!("refusing non-loopback remote door address {remote_addr}").into());
    }

    let home_listener = match tokio::net::TcpListener::bind(config.listen_addr).await {
        Ok(listener) => listener,
        Err(err)
            if allow_ephemeral_fallback && err.kind() == std::io::ErrorKind::AddrInUse =>
        {
            tokio::net::TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0))).await?
        }
        Err(err) => return Err(err.into()),
    };
    let actual_addr = home_listener.local_addr()?;
    config.listen_addr = actual_addr;

    let remote_listener = if let Some(remote_addr) = remote_listen {
        Some(tokio::net::TcpListener::bind(remote_addr).await?)
    } else {
        None
    };

    let host = AssembledHost::boot(config, false, None)?;
    if let Some((studio_url, studio_key)) = studio_override {
        *host.studio_endpoint.lock().unwrap() = studio_url;
        *host.studio_key.lock().unwrap() = Some(studio_key);
    }
    host.start();
    let home_app = build_router(Arc::clone(&host));

    let serve_fut = async move {
        let (stop_tx, _) = tokio::sync::broadcast::channel::<()>(1);
        let stop_tx_trigger = stop_tx.clone();
        let (done_tx, done_rx) = tokio::sync::oneshot::channel::<()>();
        tokio::spawn(async move {
            let _ = shutdown_rx.await;
            let _ = stop_tx_trigger.send(());
            let _ = done_tx.send(());
        });

        let mut home_stop = stop_tx.subscribe();
        let home_srv = axum::serve(home_listener, home_app).with_graceful_shutdown(async move {
            let _ = home_stop.recv().await;
        });

        let host_for_remote = Arc::clone(&host);
        let serve_all = async move {
            if let Some(r_listener) = remote_listener {
                let remote_app = build_remote_router(host_for_remote);
                let mut remote_stop = stop_tx.subscribe();
                let remote_srv =
                    axum::serve(r_listener, remote_app).with_graceful_shutdown(async move {
                        let _ = remote_stop.recv().await;
                    });
                let _ = tokio::try_join!(home_srv, remote_srv);
            } else {
                let _ = home_srv.await;
            }
        };

        // Long-lived SSE (/stream/v1/events) and keep-alive sockets can keep axum::serve waiting
        // indefinitely after shutdown_rx fires; give them a short 150ms grace window, then proceed
        // directly to host.shutdown() so SQLite WAL flushes cleanly and the desktop app exits fast.
        tokio::select! {
            _ = serve_all => {}
            _ = async {
                let _ = done_rx.await;
                tokio::time::sleep(std::time::Duration::from_millis(150)).await;
            } => {}
        }

        host.close_chat().await;
        host.shutdown()?;
        Ok(())
    };

    Ok((actual_addr, serve_fut))
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpu_lease::{GpuDevice, GpuVendor};
    use stage_port::PanelRole;

    #[test]
    fn a_stored_file_opened_by_itself_cannot_run_script() {
        for mime in ["text/html", "image/svg+xml; charset=utf-8", "application/xhtml+xml", "", "application/pdfx"] {
            assert!(asset_policy(mime).starts_with("sandbox;"), "{mime}");
        }
        assert!(!asset_policy("Application/PDF").contains("script-src"));
    }

    #[test]
    fn full_foundation_assembles_persists_projects_and_layout_and_stops_cleanly() {
        let tmp = tempfile::tempdir().unwrap();
        let cfg = HostConfig::load_or_default(tmp.path().to_path_buf()).unwrap();
        let mock_gpus = vec![GpuDevice {
            id: "amd-0".into(),
            vendor: GpuVendor::Amd,
            name: "Test 16GB".into(),
            total_vram_mb: 16384,
            reserved_headroom_mb: 1638,
        }];

        let host = AssembledHost::boot(cfg.clone(), false, Some(mock_gpus.clone())).unwrap();
        assert_eq!(host.foundation.lock().unwrap().registry.manifests().len(), 41);
        assert_eq!(host.gpu_broker.devices().len(), 1);

        // Save a project and swap 3-panel layout, then reboot from disk to prove persistence.
        let proj_dir = tmp.path().join("DemoProject");
        let rec = host
            .project_hub
            .save_project("Demo".into(), proj_dir, DocStandardProfile::default())
            .unwrap();
        host.project_hub
            .set_owner(rec.project_id, OwnerRef::Bot("codemonkey".into()), true)
            .unwrap();

        let mut layout = WorkspaceLayout::default();
        layout.swap_roles(PanelRole::Chat, PanelRole::ArtifactStage);
        host.save_layout(layout.clone()).unwrap();
        host.shutdown().unwrap();
        drop(host);

        let rebooted = AssembledHost::boot(cfg, false, Some(mock_gpus)).unwrap();
        let projects = rebooted.project_hub.list_projects().unwrap();
        assert_eq!(projects.len(), 1);
        assert!(projects[0].has_bot_access("codemonkey", &[]));
        assert_eq!(rebooted.layout.lock().unwrap().order, layout.order);
        rebooted.shutdown().unwrap();
    }

    #[test]
    fn scan_projects_folder_merges_saved_and_excludes_hidden_and_key_dirs_read_only() {
        let tmp = tempfile::tempdir().unwrap();
        let projects_root = tmp.path().join("Projects");
        let saved_dir = projects_root.join("Alpha");
        let unsaved_dir = projects_root.join("Beta");
        let hidden_dir = projects_root.join(".git");
        let android_key = projects_root.join("Catbot-android-key");
        let helio_key = projects_root.join("HelioWake-android-key");
        let generic_key = projects_root.join("my-signing-keys");
        for d in [
            &saved_dir,
            &unsaved_dir,
            &hidden_dir,
            &android_key,
            &helio_key,
            &generic_key,
        ] {
            std::fs::create_dir_all(d).unwrap();
        }
        std::fs::write(projects_root.join("stray.txt"), "ignore file").unwrap();

        let outside_dir = tmp.path().join("Outside");
        let saved = vec![
            ProjectRecord {
                project_id: Uuid::new_v4(),
                name: "Alpha".into(),
                root_path: saved_dir.clone(),
                owners: std::collections::BTreeSet::from([OwnerRef::Bot("codemonkey".into())]),
                doc_standard: DocStandardProfile::default(),
                is_open: true,
                created_at: Utc::now(),
                updated_at: Utc::now(),
            },
            ProjectRecord {
                project_id: Uuid::new_v4(),
                name: "Zeta Outside".into(),
                root_path: outside_dir,
                owners: std::collections::BTreeSet::new(),
                doc_standard: DocStandardProfile::default(),
                is_open: true,
                created_at: Utc::now(),
                updated_at: Utc::now(),
            },
        ];

        let entries = scan_projects_folder(&projects_root, &saved);
        let names: Vec<&str> = entries
            .iter()
            .filter_map(|v| v["name"].as_str())
            .collect();
        assert_eq!(names, vec!["Alpha", "Zeta Outside", "Beta"]);
        assert_eq!(entries[0]["saved"], json!(true));
        assert_eq!(entries[1]["saved"], json!(true));
        assert_eq!(entries[2]["saved"], json!(false));

        // Ensure scan did not create any files inside unsaved folder.
        assert_eq!(std::fs::read_dir(&unsaved_dir).unwrap().count(), 0);
    }

    #[tokio::test]
    async fn remote_door_requires_paired_bearer_deduplicates_writes_and_revokes_immediately() {
        let tmp = tempfile::tempdir().unwrap();
        let cfg = HostConfig::load_or_default(tmp.path().to_path_buf()).unwrap();
        let host = AssembledHost::boot(cfg, true, Some(vec![])).unwrap();

        let remote_app = build_remote_router(Arc::clone(&host));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, remote_app).await;
        });

        let client = reqwest::Client::new();
        let base = format!("http://{addr}");

        // 1. Public remote health works; protected /api/health returns 401 without a key.
        assert_eq!(
            client.get(format!("{base}/remote/health")).send().await.unwrap().status(),
            StatusCode::OK
        );
        assert_eq!(
            client.get(format!("{base}/api/health")).send().await.unwrap().status(),
            StatusCode::UNAUTHORIZED
        );

        // 2. Home-only pairing-code creation is NOT mounted on the remote door (404).
        assert_eq!(
            client
                .post(format!("{base}/rpc/v1/devices/pairing"))
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::NOT_FOUND
        );

        // 3. Issue a pairing code on the home host, exchange it once over the remote door.
        let code = host.remote_door.create_pairing_code().unwrap();
        let pair_resp = client
            .post(format!("{base}/rpc/v1/devices/pair"))
            .json(&json!({ "code": code.code, "name": "Moo Phone" }))
            .send()
            .await
            .unwrap();
        assert_eq!(pair_resp.status(), StatusCode::OK);
        let pair_body: Value = pair_resp.json().await.unwrap();
        let key = pair_body["key"].as_str().unwrap().to_string();
        let dev_id = Uuid::parse_str(pair_body["device"]["device_id"].as_str().unwrap()).unwrap();

        // 4. Bearer key unlocks remote /api/health and deduplicates mutating writes.
        let ok_health = client
            .get(format!("{base}/api/health"))
            .header(header::AUTHORIZATION, format!("Bearer {key}"))
            .send()
            .await
            .unwrap();
        assert_eq!(ok_health.status(), StatusCode::OK);

        let op_id = Uuid::new_v4().to_string();
        host.engine_hub.set_url_override("ollama", "http://127.0.0.1:9".into());
        let again = |text: &'static str| {
            let request = client.post(format!("{base}/rpc/v1/turns")).header(header::AUTHORIZATION, format!("Bearer {key}"));
            let request = request.header("x-catbot-operation-id", &op_id).header("origin", "https://pc.example.ts.net");
            async move { request.json(&json!({ "bot_id": "codemonkey", "text": text, "engine_id": "ollama" })).send().await.unwrap().json::<Value>().await.unwrap() }
        };
        let first = again("hi").await;
        assert!(first["turn_id"].is_string(), "{first}");
        assert_eq!(again("hi").await, first, "sent again, answered from before");
        let chat = Uuid::parse_str(first["thread_id"].as_str().unwrap()).unwrap();
        assert_eq!(host.chat_hub.list_messages(chat, 10).unwrap().iter().filter(|m| m.role == "user").count(), 1);

        // 5. Unpairing revokes remote access immediately.
        assert!(host.remote_door.unpair_device(dev_id));
        assert_eq!(
            client
                .get(format!("{base}/api/health"))
                .header(header::AUTHORIZATION, format!("Bearer {key}"))
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::UNAUTHORIZED
        );
    }

    #[tokio::test]
    async fn a_website_cannot_use_the_home_door() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        async fn raw_http(addr: SocketAddr, req_text: &str) -> String {
            let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
            stream.write_all(req_text.as_bytes()).await.unwrap();
            stream.shutdown().await.unwrap();
            let mut buf = String::new();
            stream.read_to_string(&mut buf).await.unwrap();
            buf
        }

        let tmp = tempfile::tempdir().unwrap();
        let cfg = HostConfig::load_or_default(tmp.path().to_path_buf()).unwrap();
        let host = AssembledHost::boot(cfg, true, Some(Vec::new())).unwrap();
        let app = build_router(Arc::clone(&host));

        // Bind on an ephemeral spare port to also prove the guard works on non-8798 ports.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        // 1. DNS rebinding: website Host on reads, SSE stream, and unknown 404 path -> 403!
        for path in ["/rpc/v1/bots", "/stream/v1/events", "/does-not-exist-404"] {
            let resp = raw_http(
                addr,
                &format!("GET {path} HTTP/1.1\r\nHost: evil.example:{}\r\nConnection: close\r\n\r\n", addr.port()),
            )
            .await;
            assert!(
                resp.starts_with("HTTP/1.1 403"),
                "DNS rebinding on {path} should return 403, got: {resp}"
            );
            assert!(!resp.contains("codemonkey"), "403 must leak no bot data");
        }

        // 2. Write from a website Origin -> 403 and nothing saved.
        let proj_dir = tmp.path().join("EvilProj");
        let payload = serde_json::to_string(&json!({
            "name": "EvilProj",
            "root_path": proj_dir,
            "doc_standard": DocStandardProfile::default()
        }))
        .unwrap();
        let evil_write = raw_http(
            addr,
            &format!(
                "POST /rpc/v1/projects HTTP/1.1\r\nHost: {addr}\r\nOrigin: https://evil.example\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
                payload.len()
            ),
        )
        .await;
        assert!(evil_write.starts_with("HTTP/1.1 403"), "got: {evil_write}");
        assert!(host.project_hub.list_projects().unwrap().is_empty());

        // 3. Write from another local web app on a different port -> 403 and nothing saved.
        let other_port = raw_http(
            addr,
            &format!(
                "POST /rpc/v1/projects HTTP/1.1\r\nHost: {addr}\r\nOrigin: http://127.0.0.1:3000\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
                payload.len()
            ),
        )
        .await;
        assert!(other_port.starts_with("HTTP/1.1 403"), "got: {other_port}");
        assert!(host.project_hub.list_projects().unwrap().is_empty());

        // 4. Catbot's own page (matching exact Origin == Host on spare port) -> 200 OK.
        let own_page = raw_http(
            addr,
            &format!(
                "POST /rpc/v1/projects HTTP/1.1\r\nHost: {addr}\r\nOrigin: http://{addr}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
                payload.len()
            ),
        )
        .await;
        assert!(own_page.starts_with("HTTP/1.1 200"), "got: {own_page}");
        assert_eq!(host.project_hub.list_projects().unwrap().len(), 1);

        // 5. Local program (CLI / desktop shell / Studio V2) with no Origin -> 200 OK.
        let no_origin = raw_http(
            addr,
            &format!("GET /rpc/v1/bots HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n"),
        )
        .await;
        assert!(no_origin.starts_with("HTTP/1.1 200"), "got: {no_origin}");
    }

    #[tokio::test]
    async fn embedded_server_shuts_down_promptly_even_with_open_sse_stream() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let tmp = tempfile::tempdir().unwrap();
        let mut cfg = HostConfig::load_or_default(tmp.path().to_path_buf()).unwrap();
        cfg.listen_addr = SocketAddr::from(([127, 0, 0, 1], 0));

        let (tx, rx) = tokio::sync::oneshot::channel::<()>();
        let (addr, serve_fut) = prepare_embedded_server(cfg, None, true, None, rx)
            .await
            .unwrap();
        let srv_handle = tokio::spawn(serve_fut);

        // Open a live long-lived SSE connection (just like WebKitGTK's EventSource).
        let mut sse = tokio::net::TcpStream::connect(addr).await.unwrap();
        sse.write_all(
            format!("GET /stream/v1/events HTTP/1.1\r\nHost: {addr}\r\nAccept: text/event-stream\r\n\r\n")
                .as_bytes(),
        )
        .await
        .unwrap();
        let mut head = [0u8; 64];
        let n = tokio::time::timeout(std::time::Duration::from_secs(2), sse.read(&mut head))
            .await
            .unwrap()
            .unwrap();
        assert!(String::from_utf8_lossy(&head[..n]).starts_with("HTTP/1.1 200"));

        // Fire shutdown while SSE is STILL open — server must finish cleanly in < 1.5s!
        let _ = tx.send(());
        let done = tokio::time::timeout(std::time::Duration::from_millis(1500), srv_handle)
            .await
            .expect("server hung waiting on open SSE stream during shutdown")
            .unwrap();
        assert!(done.is_ok());
    }

    #[tokio::test]
    async fn chief_of_staff_slot_persists_updates_and_clears() {
        let tmp = tempfile::tempdir().unwrap();
        let cfg = HostConfig::load_or_default(tmp.path().to_path_buf()).unwrap();
        let host = AssembledHost::boot(cfg, true, Some(vec![])).unwrap();

        // Assign codemonkey as Chief of Staff
        let set_res = host.set_chief_bot_id(Some("codemonkey".into())).unwrap();
        assert_eq!(set_res.as_deref(), Some("codemonkey"));
        assert_eq!(host.get_chief_bot_id().as_deref(), Some("codemonkey"));

        // Reject unknown bot IDs cleanly
        assert!(host.set_chief_bot_id(Some("does-not-exist".into())).is_err());

        // Clear Chief of Staff slot cleanly
        let cleared = host.set_chief_bot_id(None).unwrap();
        assert_eq!(cleared, None);
        assert_eq!(host.get_chief_bot_id(), None);
    }
}
