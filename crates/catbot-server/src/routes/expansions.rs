//! Out-of-process expansion reverse proxy (`/x/{id}` and `/x/{id}/{*rest}`).
//!
//! Keeps license-firewalled expansions (e.g. AGPL-3.0 `Catbot-StudioV2`) strictly out-of-process
//! on loopback (`127.0.0.1`) while serving their UI cleanly inside Catbot V2's desktop window and
//! paired remote devices. Injects `x-catbot-expansion-key` server-side so browser iframes never
//! hold the expansion secret.

use std::sync::Arc;

use axum::body::{Body, to_bytes};
use axum::extract::{Path, Request, State};
use axum::http::{HeaderValue, Method, StatusCode, header};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{any, delete, get, post};
use axum::{Json, Router};
use expansion_hub::ExpansionSpec;
use serde_json::{Value, json};

use crate::assembly::AssembledHost;

const MAX_PROXY_BODY: usize = 16 * 1024 * 1024;

pub fn home() -> Router<Arc<AssembledHost>> {
    Router::new()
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

fn resolve_expansion(host: &AssembledHost, id: &str) -> Option<(String, Option<String>, String)> {
    if id == "studio" {
        let base = host.studio_endpoint.lock().unwrap().clone();
        let key = host.studio_key.lock().unwrap().clone();
        if is_loopback_http(&base) {
            return Some((base.trim_end_matches('/').to_string(), key, "desk".into()));
        }
    }
    if id == "pitcrew" || id == "qwenchauffer" {
        let base = crate::local_prefs::LocalModelPrefs::load(&host.home_dir).pitcrew_endpoint;
        if is_loopback_http(&base) {
            return Some((base.trim_end_matches('/').to_string(), None, "desk".into()));
        }
    }
    host.expansion_hub
        .resolve(id)
        .map(|r| (r.endpoint, r.auth_key, r.ui_path))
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
        if item.id == "studio" {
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
    host.publish("expansions.changed", "expansion-hub", json!({ "id": id, "started": true }));
    Ok(Json(json!({ "ok": true, "expansion": info })))
}

async fn stop_expansion(
    State(host): State<Arc<AssembledHost>>,
    Path(id): Path<String>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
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
    let _ = host.expansion_hub.stop(&id);
    let info = host
        .expansion_hub
        .start(&id)
        .map_err(|e| (StatusCode::BAD_REQUEST, Json(json!({ "error": e.to_string() }))))?;
    host.publish("expansions.changed", "expansion-hub", json!({ "id": id, "restarted": true }));
    Ok(Json(json!({ "ok": true, "expansion": info })))
}

async fn list_workspaces(State(host): State<Arc<AssembledHost>>) -> Json<serde_json::Value> {
    let studio_base = host.studio_endpoint.lock().unwrap().clone();
    let studio_key = host.studio_key.lock().unwrap().clone();
    let online = probe_online(&studio_base, studio_key.as_deref()).await;

    let mut workspaces = vec![json!({
        "id": "studio",
        "name": "Studio V2",
        "icon": "🎨",
        "ui_path": "/x/studio/desk",
        "online": online,
    })];
    for item in host.expansion_hub.list().into_iter().filter(|e| e.enabled && e.id != "studio") {
        let resolved = host.expansion_hub.resolve(&item.id);
        let up = probe_online(&item.endpoint, resolved.and_then(|r| r.auth_key).as_deref()).await;
        workspaces.push(json!({
            "id": item.id,
            "name": item.name,
            "icon": item.icon,
            "ui_path": format!("/x/{}/{}", item.id, item.ui_path),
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
        .timeout(std::time::Duration::from_secs(30))
        .build()
    else {
        return (StatusCode::INTERNAL_SERVER_ERROR, "proxy client error").into_response();
    };

    let Ok(req_method) = reqwest::Method::from_bytes(method.as_str().as_bytes()) else {
        return (StatusCode::METHOD_NOT_ALLOWED, "unsupported method").into_response();
    };

    let mut upstream = client.request(req_method, &target);
    if let Some(k) = key {
        upstream = upstream.header("x-catbot-expansion-key", k);
    }
    if let Some(ct) = content_type
        && let Ok(ct_str) = ct.to_str()
    {
        upstream = upstream.header("content-type", ct_str);
    }
    if !body_bytes.is_empty() {
        upstream = upstream.body(body_bytes);
    }

    match upstream.send().await {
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
