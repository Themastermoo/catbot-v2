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
use axum::routing::{any, get};
use axum::{Json, Router};
use serde_json::json;

use crate::assembly::AssembledHost;

const MAX_PROXY_BODY: usize = 16 * 1024 * 1024;

pub fn home() -> Router<Arc<AssembledHost>> {
    Router::new()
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

fn resolve_expansion(host: &AssembledHost, id: &str) -> Option<(String, Option<String>)> {
    if id == "studio" {
        let base = host.studio_endpoint.lock().unwrap().clone();
        let key = host.studio_key.lock().unwrap().clone();
        if is_loopback_http(&base) {
            return Some((base.trim_end_matches('/').to_string(), key));
        }
    }
    None
}

async fn list_workspaces(State(host): State<Arc<AssembledHost>>) -> Json<serde_json::Value> {
    let studio_base = host.studio_endpoint.lock().unwrap().clone();
    let studio_key = host.studio_key.lock().unwrap().clone();
    let online = if is_loopback_http(&studio_base) {
        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(std::time::Duration::from_millis(800))
            .build()
            .ok();
        match client {
            Some(c) => {
                let mut req = c.get(format!("{}/health", studio_base.trim_end_matches('/')));
                if let Some(ref k) = studio_key {
                    req = req.header("x-catbot-expansion-key", k);
                }
                req.send().await.is_ok_and(|r| r.status().is_success())
            }
            None => false,
        }
    } else {
        false
    };

    Json(json!({
        "workspaces": [
            {
                "id": "studio",
                "name": "Studio V2",
                "icon": "🎨",
                "ui_path": "/x/studio/desk",
                "online": online,
            }
        ]
    }))
}

async fn proxy_root(
    State(host): State<Arc<AssembledHost>>,
    Path(id): Path<String>,
    req: Request,
) -> Response {
    proxy_inner(&host, &id, "desk", req).await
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
    let Some((base, key)) = resolve_expansion(host, id) else {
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
