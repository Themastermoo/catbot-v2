//! Out-of-process expansion reverse proxy (`/x/{id}` and `/x/{id}/{*rest}`).
//!
//! Keeps license-firewalled expansions (e.g. AGPL-3.0 `Catbot-StudioV2`) strictly out-of-process
//! on loopback (`127.0.0.1`) while serving their UI cleanly inside Catbot V2's desktop window and
//! paired remote devices. Injects `x-catbot-expansion-key` server-side so browser iframes never
//! hold the expansion secret.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use axum::body::{Body, to_bytes};
use axum::extract::{Path, Request, State};
use axum::http::{HeaderValue, Method, StatusCode, header};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{any, delete, get, post};
use axum::{Json, Router};
use expansion_hub::{ExpansionSpec, discover_in_dir, git_rev_for};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::assembly::AssembledHost;

const MAX_PROXY_BODY: usize = 16 * 1024 * 1024;

pub fn home() -> Router<Arc<AssembledHost>> {
    Router::new()
        .route("/rpc/v1/modules", get(list_modules))
        .route("/rpc/v1/modules/install", post(install_module))
        .route("/rpc/v1/modules/{id}", delete(remove_expansion))
        .route("/rpc/v1/modules/{id}/toggle", post(toggle_module))
        .route("/rpc/v1/modules/{id}/update", post(update_module))
        .route("/rpc/v1/modules/{id}/start", post(start_expansion))
        .route("/rpc/v1/modules/{id}/stop", post(stop_expansion))
        .route("/rpc/v1/modules/{id}/restart", post(restart_expansion))
        .route("/rpc/v1/expansions/managed", get(list_expansions).post(register_expansion))
        .route("/rpc/v1/expansions/managed/{id}", delete(remove_expansion))
        .route("/rpc/v1/expansions/managed/{id}/start", post(start_expansion))
        .route("/rpc/v1/expansions/managed/{id}/stop", post(stop_expansion))
        .route("/rpc/v1/expansions/managed/{id}/restart", post(restart_expansion))
        .route("/rpc/v1/expansions/workspaces", get(list_workspaces))
        .route("/x/{id}", any(proxy_root))
        .route("/x/{id}/", any(proxy_root))
        .route("/x/{id}/{*rest}", any(proxy_subpath))
}

pub fn remote() -> Router<Arc<AssembledHost>> {
    Router::new()
        .route("/rpc/v1/expansions/workspaces", get(list_workspaces))
        .route("/x/{id}", any(proxy_root))
        .route("/x/{id}/", any(proxy_root))
        .route("/x/{id}/{*rest}", any(proxy_subpath))
}

fn is_loopback_http(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("http://") else { return false };
    let host = rest.split('/').next().unwrap_or("");
    host.starts_with("127.0.0.1:")
        || host == "127.0.0.1"
        || host.starts_with("localhost:")
        || host == "localhost"
        || host.starts_with("[::1]:")
        || host == "[::1]"
}

fn sync_studio_host_from_hub(host: &AssembledHost) {
    if let Some(found) = host.expansion_hub.resolve("studio") {
        if is_loopback_http(&found.endpoint) {
            *host.studio_endpoint.lock().unwrap() = found.endpoint;
        }
        if found.auth_key.is_some() {
            *host.studio_key.lock().unwrap() = found.auth_key;
        }
    }
}

fn resolve_expansion(host: &AssembledHost, id: &str) -> Option<(String, Option<String>, String)> {
    if id == "studio" {
        let entry = host.expansion_hub.get("studio");
        if let Some(ref e) = entry
            && !e.enabled
        {
            return None;
        }
        let managed_running = entry.as_ref().is_some_and(|e| e.managed_running);
        let base = host.studio_endpoint.lock().unwrap().clone();
        let key = host.studio_key.lock().unwrap().clone();
        if let Some(found) = host.expansion_hub.resolve("studio") {
            let (resolved_base, resolved_key) = if managed_running {
                (found.endpoint, found.auth_key.or(key))
            } else {
                let b = if is_loopback_http(&base) {
                    base.trim_end_matches('/').to_string()
                } else {
                    found.endpoint
                };
                (b, key.or(found.auth_key))
            };
            return Some((resolved_base, resolved_key, found.ui_path));
        }
        if is_loopback_http(&base) {
            return Some((base.trim_end_matches('/').to_string(), key, "desk".into()));
        }
    }
    if let Some(found) = host.expansion_hub.resolve(id) {
        return Some((found.endpoint, found.auth_key, found.ui_path));
    }
    if id == "pitcrew" || id == "qwenchauffer" {
        // Respect explicit disable when pitcrew is registered in expansion_hub.
        if let Some(entry) = host.expansion_hub.get("pitcrew") {
            if entry.enabled && is_loopback_http(&entry.endpoint) {
                return Some((entry.endpoint, None, entry.ui_path));
            }
            return None;
        }
        let base = crate::local_prefs::LocalModelPrefs::load(&host.home_dir).pitcrew_endpoint;
        if is_loopback_http(&base) {
            return Some((base.trim_end_matches('/').to_string(), None, "desk".into()));
        }
    }
    None
}

fn default_projects_dir() -> PathBuf {
    std::env::var_os("HOME")
        .map(|h| PathBuf::from(h).join("Projects"))
        .unwrap_or_else(|| PathBuf::from("Projects"))
}

/// Ensures local companion modules with a `catbot-module.json` (like Catbot PitCrew) are
/// registered in `expansion_hub` on first sight so they can be updated independently.
fn ensure_known_local_modules(host: &AssembledHost) {
    let projects = default_projects_dir();
    let pitcrew_dir = projects.join("CatbotPitCrew");
    if host.expansion_hub.get("pitcrew").is_none() && pitcrew_dir.join("catbot-module.json").is_file() {
        let _ = host.expansion_hub.install_from_dir(&pitcrew_dir);
    }
}

async fn send_graceful_shutdown(base: &str, key: Option<&str>) {
    if !is_loopback_http(base) {
        return;
    }
    let Ok(client) = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_millis(500))
        .build()
    else {
        return;
    };
    let mut req = client.post(format!("{}/api/shutdown", base.trim_end_matches('/')));
    if let Some(k) = key {
        req = req.header("x-catbot-expansion-key", k);
    }
    let _ = req.send().await;
}

async fn list_modules(State(host): State<Arc<AssembledHost>>) -> Json<Value> {
    ensure_known_local_modules(&host);
    let projects_dir = default_projects_dir();
    let discovered = discover_in_dir(&projects_dir);

    let studio_base = host.studio_endpoint.lock().unwrap().clone();
    let studio_key = host.studio_key.lock().unwrap().clone();
    let studio_online = probe_online(&studio_base, studio_key.as_deref()).await;

    let managed_list = host.expansion_hub.list();
    let mut installed = Vec::new();
    let mut installed_ids = std::collections::HashSet::new();

    for item in managed_list {
        installed_ids.insert(item.id.clone());
        let resolved = host.expansion_hub.resolve(&item.id);
        let (endpoint, key_opt) = if item.id == "studio" {
            if let Some((b, k, _)) = resolve_expansion(&host, "studio") {
                (b, k)
            } else {
                (item.endpoint.clone(), resolved.and_then(|r| r.auth_key))
            }
        } else {
            (item.endpoint.clone(), resolved.and_then(|r| r.auth_key))
        };
        let online = probe_online(&endpoint, key_opt.as_deref()).await;
        let git_rev = if item.working_dir.trim().is_empty() {
            None
        } else {
            git_rev_for(std::path::Path::new(item.working_dir.trim()))
        };
        installed.push(json!({
            "id": item.id,
            "name": item.name,
            "icon": item.icon,
            "description": item.description,
            "endpoint": item.endpoint,
            "ui_path": item.ui_path,
            "command": item.command,
            "args": item.args,
            "working_dir": item.working_dir,
            "build_command": item.build_command,
            "auto_start": item.auto_start,
            "enabled": item.enabled,
            "has_key": item.has_key,
            "managed_running": item.managed_running,
            "online": online,
            "git_rev": git_rev,
            "last_updated": item.last_updated,
            "builtin": false,
        }));
    }

    if !installed_ids.contains("studio") {
        let studio_dir = projects_dir.join("Catbot-StudioV2");
        installed.push(json!({
            "id": "studio",
            "name": "Catbot Studio V2",
            "icon": "🎨",
            "description": "Out-of-process ComfyUI + Local VLM creative suite (AGPL-3.0).",
            "endpoint": studio_base,
            "ui_path": "desk",
            "working_dir": studio_dir.to_string_lossy(),
            "build_command": "cargo build --release --offline -p studio-engine",
            "enabled": true,
            "online": studio_online,
            "managed_running": studio_online,
            "has_key": studio_key.is_some(),
            "git_rev": git_rev_for(&studio_dir),
            "last_updated": "",
            "builtin": true,
        }));
        installed_ids.insert("studio".into());
    }

    let available: Vec<Value> = discovered
        .into_iter()
        .filter(|d| !installed_ids.contains(&d.manifest.id))
        .map(|d| {
            json!({
                "id": d.manifest.id,
                "name": d.manifest.name,
                "icon": d.manifest.icon,
                "description": d.manifest.description,
                "endpoint": d.manifest.endpoint,
                "ui_path": d.manifest.ui_path,
                "path": d.path,
                "build_command": d.manifest.build_command,
                "binary_exists": d.binary_exists,
                "git_rev": d.git_rev,
            })
        })
        .collect();

    Json(json!({
        "projects_dir": projects_dir.to_string_lossy(),
        "installed": installed,
        "available": available,
    }))
}

#[derive(Deserialize)]
struct InstallModuleReq {
    path: Option<String>,
    spec: Option<ExpansionSpec>,
    #[serde(default)]
    build_if_missing: bool,
}

async fn install_module(
    State(host): State<Arc<AssembledHost>>,
    Json(req): Json<InstallModuleReq>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let info = if let Some(raw_path) = req.path.filter(|p| !p.trim().is_empty()) {
        let expanded = if let Some(rest) = raw_path.trim().strip_prefix("~/") {
            std::env::var_os("HOME")
                .map(|h| PathBuf::from(h).join(rest))
                .unwrap_or_else(|| PathBuf::from(raw_path.trim()))
        } else {
            PathBuf::from(raw_path.trim())
        };
        host.expansion_hub
            .install_from_dir(&expanded)
            .map_err(|e| (StatusCode::BAD_REQUEST, Json(json!({ "error": e.to_string() }))))?
    } else if let Some(spec) = req.spec {
        host.expansion_hub
            .register(spec, None)
            .map_err(|e| (StatusCode::BAD_REQUEST, Json(json!({ "error": e.to_string() }))))?
    } else {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Provide either a module folder path or a module spec." })),
        ));
    };

    let mut build_result = None;
    let bin_missing = !info.command.is_empty() && !std::path::Path::new(&info.command).is_file();
    if (req.build_if_missing || bin_missing) && !info.build_command.trim().is_empty() {
        let hub = Arc::clone(&host.expansion_hub);
        let mid = info.id.clone();
        let res = tokio::task::spawn_blocking(move || hub.update_module(&mid, false))
            .await
            .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))))?
            .map_err(|e| (StatusCode::BAD_REQUEST, Json(json!({ "error": e.to_string() }))))?;
        build_result = Some(res);
    }

    if info.enabled && !info.command.trim().is_empty() && !probe_online(&info.endpoint, None).await {
        let _ = host.expansion_hub.start(&info.id);
    }
    host.publish("expansions.changed", "expansion-hub", json!({ "id": info.id, "installed": true }));
    Ok(Json(json!({ "ok": true, "module": info, "build": build_result })))
}

#[derive(Deserialize)]
struct ToggleModuleReq {
    enabled: bool,
}

async fn toggle_module(
    State(host): State<Arc<AssembledHost>>,
    Path(id): Path<String>,
    Json(req): Json<ToggleModuleReq>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let existing = host.expansion_hub.get(&id);
    if !req.enabled
        && let Some(ref ex) = existing
    {
        send_graceful_shutdown(&ex.endpoint, None).await;
    }
    let info = host
        .expansion_hub
        .set_enabled(&id, req.enabled)
        .map_err(|e| (StatusCode::BAD_REQUEST, Json(json!({ "error": e.to_string() }))))?;
    if req.enabled && !info.command.trim().is_empty() && !probe_online(&info.endpoint, None).await {
        let _ = host.expansion_hub.start(&id);
    }
    host.publish(
        "expansions.changed",
        "expansion-hub",
        json!({ "id": id, "enabled": req.enabled }),
    );
    Ok(Json(json!({ "ok": true, "module": info })))
}

#[derive(Deserialize, Default)]
struct UpdateModuleReq {
    #[serde(default = "default_true_flag")]
    pull_git: bool,
}

fn default_true_flag() -> bool {
    true
}

async fn update_module(
    State(host): State<Arc<AssembledHost>>,
    Path(id): Path<String>,
    body: Option<Json<UpdateModuleReq>>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    ensure_known_local_modules(&host);
    // If the user clicked Update on builtin Studio V2, install its manifest on the fly so it updates cleanly too.
    if id == "studio" && host.expansion_hub.get("studio").is_none() {
        let studio_dir = default_projects_dir().join("Catbot-StudioV2");
        if studio_dir.join("catbot-module.json").is_file() {
            let _ = host.expansion_hub.install_from_dir(&studio_dir);
        }
    }
    let pull_git = body.map(|b| b.pull_git).unwrap_or(true);
    let hub = Arc::clone(&host.expansion_hub);
    let mid = id.clone();
    let result = tokio::task::spawn_blocking(move || hub.update_module(&mid, pull_git))
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))))?
        .map_err(|e| (StatusCode::BAD_REQUEST, Json(json!({ "error": e.to_string() }))))?;

    let mut restarted = false;
    let mut online = false;
    if let Some(info) = host.expansion_hub.get(&id)
        && info.enabled
        && !info.command.trim().is_empty()
    {
        let stop_key = resolve_expansion(&host, &id).and_then(|(_, k, _)| k);
        send_graceful_shutdown(&info.endpoint, stop_key.as_deref()).await;
        let _ = host.expansion_hub.stop(&id);
        tokio::time::sleep(Duration::from_millis(250)).await;
        if host.expansion_hub.start(&id).is_ok() {
            if id == "studio" {
                sync_studio_host_from_hub(&host);
            }
            restarted = true;
            let probe_key = resolve_expansion(&host, &id).and_then(|(_, k, _)| k);
            for _ in 0..10 {
                tokio::time::sleep(Duration::from_millis(150)).await;
                if probe_online(&info.endpoint, probe_key.as_deref()).await {
                    online = true;
                    break;
                }
            }
        }
    }

    host.publish(
        "expansions.changed",
        "expansion-hub",
        json!({ "id": id, "updated": true, "git_rev": result.git_rev }),
    );
    Ok(Json(json!({
        "ok": true,
        "update": result,
        "restarted": restarted,
        "online": online,
    })))
}

async fn probe_online(base: &str, key: Option<&str>) -> bool {
    if !is_loopback_http(base) {
        return false;
    }
    let Ok(client) = reqwest::Client::builder()
        .no_proxy()
        .timeout(std::time::Duration::from_millis(600))
        .build()
    else {
        return false;
    };
    let mut req = client.get(format!("{}/health", base.trim_end_matches('/')));
    if let Some(k) = key {
        req = req.header("x-catbot-expansion-key", k);
    }
    req.send().await.is_ok_and(|r| r.status().is_success())
}

async fn list_expansions(State(host): State<Arc<AssembledHost>>) -> Json<Value> {
    let studio_base = host.studio_endpoint.lock().unwrap().clone();
    let studio_key = host.studio_key.lock().unwrap().clone();
    let studio_online = probe_online(&studio_base, studio_key.as_deref()).await;
    let pitcrew_base = crate::local_prefs::LocalModelPrefs::load(&host.home_dir).pitcrew_endpoint;
    let pitcrew_online = probe_online(&pitcrew_base, None).await;

    let mut out = vec![
        json!({
            "id": "studio",
            "name": "Catbot Studio V2",
            "icon": "🎨",
            "description": "Out-of-process ComfyUI + Local VLM creative suite (AGPL-3.0).",
            "endpoint": studio_base,
            "ui_path": "desk",
            "builtin": true,
            "online": studio_online,
            "managed_running": studio_online,
            "has_key": studio_key.is_some(),
            "enabled": true,
        }),
        json!({
            "id": "pitcrew",
            "name": "Catbot PitCrew",
            "icon": "🏁",
            "description": "Dual-GPU local model router & expandable Team-of-Experts swarm.",
            "endpoint": pitcrew_base,
            "ui_path": "desk",
            "builtin": true,
            "online": pitcrew_online,
            "managed_running": pitcrew_online,
            "has_key": false,
            "enabled": true,
        }),
    ];

    for item in host.expansion_hub.list() {
        if item.id == "studio" || item.id == "pitcrew" {
            continue;
        }
        let resolved = host.expansion_hub.resolve(&item.id);
        let online = probe_online(&item.endpoint, resolved.and_then(|r| r.auth_key).as_deref()).await;
        out.push(json!({
            "id": item.id,
            "name": item.name,
            "icon": item.icon,
            "description": item.description,
            "endpoint": item.endpoint,
            "ui_path": item.ui_path,
            "command": item.command,
            "args": item.args,
            "working_dir": item.working_dir,
            "auto_start": item.auto_start,
            "enabled": item.enabled,
            "has_key": item.has_key,
            "managed_running": item.managed_running,
            "online": online,
            "builtin": false,
        }));
    }

    Json(json!({ "expansions": out }))
}

async fn register_expansion(
    State(host): State<Arc<AssembledHost>>,
    Json(spec): Json<ExpansionSpec>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let info = host
        .expansion_hub
        .register(spec, None)
        .map_err(|e| (StatusCode::BAD_REQUEST, Json(json!({ "error": e.to_string() }))))?;
    host.publish("expansions.changed", "expansion-hub", json!({ "id": info.id }));
    Ok(Json(json!({ "ok": true, "expansion": info })))
}

async fn remove_expansion(
    State(host): State<Arc<AssembledHost>>,
    Path(id): Path<String>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    if let Some(info) = host.expansion_hub.get(&id) {
        send_graceful_shutdown(&info.endpoint, None).await;
    }
    let removed = host
        .expansion_hub
        .remove(&id)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))))?;
    host.publish("expansions.changed", "expansion-hub", json!({ "deleted": id }));
    Ok(Json(json!({ "ok": removed })))
}

async fn start_expansion(
    State(host): State<Arc<AssembledHost>>,
    Path(id): Path<String>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let info = host
        .expansion_hub
        .start(&id)
        .map_err(|e| (StatusCode::BAD_REQUEST, Json(json!({ "error": e.to_string() }))))?;
    if id == "studio" {
        sync_studio_host_from_hub(&host);
    }
    host.publish("expansions.changed", "expansion-hub", json!({ "id": id, "started": true }));
    Ok(Json(json!({ "ok": true, "expansion": info })))
}

async fn stop_expansion(
    State(host): State<Arc<AssembledHost>>,
    Path(id): Path<String>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    if let Some((base, key, _)) = resolve_expansion(&host, &id) {
        send_graceful_shutdown(&base, key.as_deref()).await;
    } else if let Some(info) = host.expansion_hub.get(&id) {
        send_graceful_shutdown(&info.endpoint, None).await;
    }
    let stopped = host
        .expansion_hub
        .stop(&id)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))))?;
    host.publish("expansions.changed", "expansion-hub", json!({ "id": id, "stopped": true }));
    Ok(Json(json!({ "ok": true, "stopped": stopped })))
}

async fn restart_expansion(
    State(host): State<Arc<AssembledHost>>,
    Path(id): Path<String>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    if let Some((base, key, _)) = resolve_expansion(&host, &id) {
        send_graceful_shutdown(&base, key.as_deref()).await;
    } else if let Some(info) = host.expansion_hub.get(&id) {
        send_graceful_shutdown(&info.endpoint, None).await;
    }
    let _ = host.expansion_hub.stop(&id);
    tokio::time::sleep(Duration::from_millis(200)).await;
    let info = host
        .expansion_hub
        .start(&id)
        .map_err(|e| (StatusCode::BAD_REQUEST, Json(json!({ "error": e.to_string() }))))?;
    if id == "studio" {
        sync_studio_host_from_hub(&host);
    }
    host.publish("expansions.changed", "expansion-hub", json!({ "id": id, "restarted": true }));
    Ok(Json(json!({ "ok": true, "expansion": info })))
}

async fn list_workspaces(State(host): State<Arc<AssembledHost>>) -> Json<serde_json::Value> {
    ensure_known_local_modules(&host);
    let studio_base = host.studio_endpoint.lock().unwrap().clone();
    let studio_key = host.studio_key.lock().unwrap().clone();
    let studio_online = probe_online(&studio_base, studio_key.as_deref()).await;
    let studio_entry = host.expansion_hub.get("studio");
    let studio_bin_exists = default_projects_dir()
        .join("Catbot-StudioV2/target/release/studio-engine")
        .is_file()
        || default_projects_dir()
            .join("Catbot-StudioV2/target/debug/studio-engine")
            .is_file();
    let studio_installed_and_enabled = match &studio_entry {
        Some(entry) => entry.enabled,
        None => studio_online || studio_bin_exists,
    };

    let mut workspaces = Vec::new();
    if studio_installed_and_enabled {
        workspaces.push(json!({
            "id": "studio",
            "name": "Studio",
            "title": "Catbot Studio V2",
            "icon": "🎨",
            "ui_path": "/x/studio/desk",
            "installed": true,
            "enabled": true,
            "online": studio_online,
        }));
    }
    for item in host.expansion_hub.list().into_iter().filter(|e| e.enabled && e.id != "studio") {
        let resolved = host.expansion_hub.resolve(&item.id);
        let up = probe_online(&item.endpoint, resolved.and_then(|r| r.auth_key).as_deref()).await;
        let short = if item.id == "pitcrew" {
            "PitCrew".to_string()
        } else {
            item.name.clone()
        };
        workspaces.push(json!({
            "id": item.id,
            "name": short,
            "title": item.name,
            "icon": item.icon,
            "ui_path": format!("/x/{}/{}", item.id, item.ui_path),
            "installed": true,
            "enabled": true,
            "online": up,
        }));
    }

    Json(json!({ "workspaces": workspaces }))
}

async fn proxy_root(
    State(host): State<Arc<AssembledHost>>,
    Path(id): Path<String>,
    req: Request,
) -> Response {
    let default_path = resolve_expansion(&host, &id).map(|(_, _, p)| p).unwrap_or_else(|| "desk".into());
    proxy_inner(&host, &id, &default_path, req).await
}

async fn proxy_subpath(
    State(host): State<Arc<AssembledHost>>,
    Path((id, rest)): Path<(String, String)>,
    req: Request,
) -> Response {
    proxy_inner(&host, &id, &rest, req).await
}

async fn proxy_inner(host: &AssembledHost, id: &str, subpath: &str, req: Request) -> Response {
    if subpath.contains("..") || subpath.contains('\\') {
        return (StatusCode::BAD_REQUEST, "invalid expansion path").into_response();
    }
    let Some((base, key, _)) = resolve_expansion(host, id) else {
        return (StatusCode::NOT_FOUND, format!("Unknown expansion '{id}'.")).into_response();
    };

    let method = req.method().clone();
    let query = req.uri().query().map(|q| format!("?{q}")).unwrap_or_default();
    let target = format!("{base}/{}{query}", subpath.trim_start_matches('/'));
    let content_type = req.headers().get(header::CONTENT_TYPE).cloned();
    let body_bytes = if matches!(method, Method::GET | Method::HEAD) {
        Vec::new()
    } else {
        match to_bytes(req.into_body(), MAX_PROXY_BODY).await {
            Ok(b) => b.to_vec(),
            Err(_) => return (StatusCode::PAYLOAD_TOO_LARGE, "request body too large").into_response(),
        }
    };

    let Ok(client) = reqwest::Client::builder()
        .no_proxy()
        .timeout(std::time::Duration::from_secs(240))
        .build()
    else {
        return (StatusCode::INTERNAL_SERVER_ERROR, "proxy client error").into_response();
    };

    let Ok(req_method) = reqwest::Method::from_bytes(method.as_str().as_bytes()) else {
        return (StatusCode::METHOD_NOT_ALLOWED, "unsupported method").into_response();
    };

    let send_once = |auth_key: Option<&str>| {
        let mut upstream = client.request(req_method.clone(), &target);
        if let Some(k) = auth_key {
            upstream = upstream.header("x-catbot-expansion-key", k);
        }
        if let Some(ct) = content_type.as_ref()
            && let Ok(ct_str) = ct.to_str()
        {
            upstream = upstream.header("content-type", ct_str);
        }
        if !body_bytes.is_empty() {
            upstream = upstream.body(body_bytes.clone());
        }
        upstream.send()
    };

    let mut result = send_once(key.as_deref()).await;
    if id == "studio"
        && let Ok(ref resp) = result
        && resp.status() == reqwest::StatusCode::UNAUTHORIZED
    {
        // Fallback between runtime host.studio_key and persisted expansion_hub key.
        let host_k = host.studio_key.lock().unwrap().clone();
        let hub_k = host.expansion_hub.resolve("studio").and_then(|f| f.auth_key);
        let alt_key = if key == host_k { hub_k } else { host_k };
        if alt_key.is_some() && alt_key != key {
            result = send_once(alt_key.as_deref()).await;
        }
    }

    match result {
        Ok(resp) => {
            let status = StatusCode::from_u16(resp.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
            let ct = resp
                .headers()
                .get(reqwest::header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("application/octet-stream")
                .to_string();
            let bytes = resp.bytes().await.unwrap_or_default();
            let mut out = Response::new(Body::from(bytes));
            *out.status_mut() = status;
            if let Ok(v) = HeaderValue::from_str(&ct) {
                out.headers_mut().insert(header::CONTENT_TYPE, v);
            }
            out.headers_mut().insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("SAMEORIGIN"));
            out.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
            out
        }
        Err(_) => (
            StatusCode::SERVICE_UNAVAILABLE,
            Html(format!(
                "<!DOCTYPE html><html><body style='margin:0;background:#0b0f17;color:#94a3b8;font-family:system-ui;padding:24px'>\
                 <h3 style='color:#e5edf8;margin-top:0'>Expansion '{id}' is offline</h3>\
                 <p>The out-of-process engine is not answering on <code>{base}</code>.</p>\
                 </body></html>"
            )),
        )
            .into_response(),
    }
}
