//! HTTP routes for Catbot's embedded managed Firefox card (`/rpc/v1/firefox/*`).

use std::sync::Arc;

use axum::extract::{Query, State};
use axum::http::{StatusCode, header};
use axum::response::IntoResponse;
use axum::routing::{get, post};
use axum::{Json, Router};
use firefox_pane::InputEvent;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::assembly::AssembledHost;

pub fn home() -> Router<Arc<AssembledHost>> {
    shared_routes()
        .route("/rpc/v1/firefox/install", post(install_firefox))
        .route("/rpc/v1/firefox/popout", post(popout_firefox))
}

pub fn remote() -> Router<Arc<AssembledHost>> {
    shared_routes()
}

fn shared_routes() -> Router<Arc<AssembledHost>> {
    Router::new()
        .route("/rpc/v1/firefox/status", get(status))
        .route("/rpc/v1/firefox/start", post(start_firefox))
        .route("/rpc/v1/firefox/stop", post(stop_firefox))
        .route("/rpc/v1/firefox/navigate", post(navigate))
        .route("/rpc/v1/firefox/back", post(back))
        .route("/rpc/v1/firefox/forward", post(forward))
        .route("/rpc/v1/firefox/reload", post(reload))
        .route("/rpc/v1/firefox/tabs/new", post(new_tab))
        .route("/rpc/v1/firefox/tabs/switch", post(switch_tab))
        .route("/rpc/v1/firefox/tabs/close", post(close_tab))
        .route("/rpc/v1/firefox/input", post(send_input))
        .route("/rpc/v1/firefox/viewport", post(set_viewport))
        .route("/rpc/v1/firefox/frame", get(frame_png))
}

fn err_json(code: StatusCode, msg: impl Into<String>) -> (StatusCode, Json<Value>) {
    (code, Json(json!({ "error": msg.into() })))
}

async fn status(State(host): State<Arc<AssembledHost>>) -> Json<Value> {
    let st = host.firefox_pane.status().await;
    Json(json!({ "firefox": st }))
}

async fn install_firefox(
    State(host): State<Arc<AssembledHost>>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let progress = host
        .firefox_pane
        .start_install()
        .map_err(|e| err_json(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(json!({ "ok": true, "install": progress })))
}

#[derive(Deserialize, Default)]
struct StartReq {
    url: Option<String>,
    #[serde(default = "default_true")]
    allow_system_fallback: bool,
}

fn default_true() -> bool {
    true
}

async fn start_firefox(
    State(host): State<Arc<AssembledHost>>,
    body: Option<Json<StartReq>>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let req = body.map(|Json(v)| v).unwrap_or_default();
    let st = host
        .firefox_pane
        .start(req.url.as_deref(), req.allow_system_fallback)
        .await
        .map_err(|e| err_json(StatusCode::BAD_REQUEST, e.to_string()))?;
    Ok(Json(json!({ "ok": true, "firefox": st })))
}

async fn stop_firefox(State(host): State<Arc<AssembledHost>>) -> Json<Value> {
    let st = host.firefox_pane.stop().await;
    Json(json!({ "ok": true, "firefox": st }))
}

#[derive(Deserialize)]
struct NavigateReq {
    url: String,
    #[serde(default)]
    new_tab: bool,
}

async fn navigate(
    State(host): State<Arc<AssembledHost>>,
    Json(req): Json<NavigateReq>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let st = host
        .firefox_pane
        .navigate(&req.url, req.new_tab, Some("user"), false)
        .await
        .map_err(|e| err_json(StatusCode::BAD_REQUEST, e.to_string()))?;
    Ok(Json(json!({ "ok": true, "firefox": st })))
}

async fn back(
    State(host): State<Arc<AssembledHost>>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let st = host
        .firefox_pane
        .back(Some("user"))
        .await
        .map_err(|e| err_json(StatusCode::BAD_REQUEST, e.to_string()))?;
    Ok(Json(json!({ "ok": true, "firefox": st })))
}

async fn forward(
    State(host): State<Arc<AssembledHost>>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let st = host
        .firefox_pane
        .forward()
        .await
        .map_err(|e| err_json(StatusCode::BAD_REQUEST, e.to_string()))?;
    Ok(Json(json!({ "ok": true, "firefox": st })))
}

async fn reload(
    State(host): State<Arc<AssembledHost>>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let st = host
        .firefox_pane
        .reload()
        .await
        .map_err(|e| err_json(StatusCode::BAD_REQUEST, e.to_string()))?;
    Ok(Json(json!({ "ok": true, "firefox": st })))
}

#[derive(Deserialize, Default)]
struct NewTabReq {
    url: Option<String>,
}

async fn new_tab(
    State(host): State<Arc<AssembledHost>>,
    body: Option<Json<NewTabReq>>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let req = body.map(|Json(v)| v).unwrap_or_default();
    let st = host
        .firefox_pane
        .new_tab(req.url.as_deref())
        .await
        .map_err(|e| err_json(StatusCode::BAD_REQUEST, e.to_string()))?;
    Ok(Json(json!({ "ok": true, "firefox": st })))
}

#[derive(Deserialize)]
struct TabHandleReq {
    handle: String,
}

async fn switch_tab(
    State(host): State<Arc<AssembledHost>>,
    Json(req): Json<TabHandleReq>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let st = host
        .firefox_pane
        .switch_tab(&req.handle)
        .await
        .map_err(|e| err_json(StatusCode::BAD_REQUEST, e.to_string()))?;
    Ok(Json(json!({ "ok": true, "firefox": st })))
}

async fn close_tab(
    State(host): State<Arc<AssembledHost>>,
    Json(req): Json<TabHandleReq>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let st = host
        .firefox_pane
        .close_tab(&req.handle)
        .await
        .map_err(|e| err_json(StatusCode::BAD_REQUEST, e.to_string()))?;
    Ok(Json(json!({ "ok": true, "firefox": st })))
}

async fn send_input(
    State(host): State<Arc<AssembledHost>>,
    Json(ev): Json<InputEvent>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let st = host
        .firefox_pane
        .send_input(ev, Some("user"))
        .await
        .map_err(|e| err_json(StatusCode::BAD_REQUEST, e.to_string()))?;
    Ok(Json(json!({ "ok": true, "firefox": st })))
}

#[derive(Deserialize)]
struct ViewportReq {
    width: u32,
    height: u32,
}

async fn set_viewport(
    State(host): State<Arc<AssembledHost>>,
    Json(req): Json<ViewportReq>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let st = host
        .firefox_pane
        .set_viewport(req.width, req.height)
        .await
        .map_err(|e| err_json(StatusCode::BAD_REQUEST, e.to_string()))?;
    Ok(Json(json!({ "ok": true, "firefox": st })))
}

#[derive(Deserialize, Default)]
struct FrameQuery {
    #[serde(default)]
    fresh: bool,
}

async fn frame_png(
    Query(q): Query<FrameQuery>,
    State(host): State<Arc<AssembledHost>>,
) -> impl IntoResponse {
    match host.firefox_pane.frame_png(q.fresh).await {
        Ok((png, seq, url, _title)) if !png.is_empty() => (
            StatusCode::OK,
            [
                (header::CONTENT_TYPE, "image/png".to_string()),
                (header::CACHE_CONTROL, "no-store".to_string()),
                (
                    header::HeaderName::from_static("x-firefox-seq"),
                    seq.to_string(),
                ),
                (header::HeaderName::from_static("x-firefox-url"), url),
            ],
            png,
        )
            .into_response(),
        Ok(_) => (StatusCode::NO_CONTENT, Vec::<u8>::new()).into_response(),
        Err(e) => err_json(StatusCode::SERVICE_UNAVAILABLE, e.to_string()).into_response(),
    }
}

#[derive(Deserialize, Default)]
struct PopoutReq {
    url: Option<String>,
}

async fn popout_firefox(
    State(host): State<Arc<AssembledHost>>,
    body: Option<Json<PopoutReq>>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let req = body.map(|Json(v)| v).unwrap_or_default();
    let url = host
        .firefox_pane
        .popout_current(req.url.as_deref())
        .await
        .map_err(|e| err_json(StatusCode::BAD_REQUEST, e.to_string()))?;
    Ok(Json(json!({ "ok": true, "url": url })))
}
