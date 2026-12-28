//! AIs: models, install, sign-in, usage. Adapters only: each handler reads the request, calls a brick, and answers.

use std::collections::HashMap;
use std::sync::Arc;

use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::Html;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::assembly::AssembledHost;
use crate::check_loopback_origin;

type Host = State<Arc<AssembledHost>>;
type Answer = Result<Json<Value>, (StatusCode, Json<Value>)>;

fn bad(status: StatusCode, why: impl ToString) -> (StatusCode, Json<Value>) {
    (status, Json(json!({ "error": why.to_string() })))
}

fn at_home(headers: &HeaderMap) -> Result<(), (StatusCode, Json<Value>)> {
    check_loopback_origin(headers).map_err(|s| bad(s, "This is done on the computer Catbot runs on."))
}

/// Served at the home door.
pub fn home() -> Router<Arc<AssembledHost>> {
    Router::new()
        .route("/rpc/v1/engines/{id}/models", get(models))
        .route("/rpc/v1/engines/{id}/install", get(install_state).post(install))
        .route("/rpc/v1/engines/{id}/latest", get(latest))
        .route("/rpc/v1/engines/{id}/login", post(start_login))
        .route("/rpc/v1/engines/login/{login_id}", get(login_status).delete(cancel_login))
        .route("/rpc/v1/engines/login/{login_id}/code", post(submit_code))
        .route("/rpc/v1/engines/openrouter/logged-in", get(openrouter_back))
        .route("/rpc/v1/engines/chatgpt/sign-out", post(sign_out_plan))
        .route("/rpc/v1/usage", get(usage))
        .route("/rpc/v1/usage/limits", get(get_spend_limits).put(put_spend_limits))
}

/// Served to paired devices too, behind their key. Leave out what only the home computer may do.
pub fn remote() -> Router<Arc<AssembledHost>> {
    Router::new().route("/rpc/v1/engines/{id}/models", get(models)).route("/rpc/v1/usage", get(usage))
}

#[derive(Deserialize)]
struct ModelsQuery {
    /// Ask the program or the API when no list is known yet.
    ask: Option<String>,
    /// Ask even when one is.
    again: Option<String>,
}

async fn models(Path(id): Path<String>, Query(q): Query<ModelsQuery>, State(host): Host) -> Answer {
    let on = |v: &Option<String>| v.as_deref().is_some_and(|v| v == "1" || v == "true");
    let list = host.engine_hub.list_models(&id, on(&q.ask), on(&q.again)).await.map_err(|e| bad(StatusCode::NOT_FOUND, e))?;
    Ok(Json(json!(list)))
}

async fn install_state(Path(id): Path<String>, State(host): Host) -> Answer {
    Ok(Json(json!(host.engine_hub.install_state(&id).map_err(|e| bad(StatusCode::NOT_FOUND, e))?)))
}

async fn install(headers: HeaderMap, Path(id): Path<String>, State(host): Host) -> Answer {
    at_home(&headers)?;
    Ok(Json(json!(host.engine_hub.start_install(&id).map_err(|e| bad(StatusCode::BAD_REQUEST, e))?)))
}

async fn latest(Path(id): Path<String>, State(host): Host) -> Answer {
    Ok(Json(json!(host.engine_hub.latest(&id).await.map_err(|e| bad(StatusCode::BAD_GATEWAY, e))?)))
}

async fn start_login(headers: HeaderMap, Path(id): Path<String>, State(host): Host) -> Answer {
    at_home(&headers)?;
    // Where a browser on this computer comes back to: this very door.
    let port = headers.get(header::HOST).and_then(|h| h.to_str().ok()).and_then(|h| h.rsplit_once(':')).and_then(|(_, port)| port.parse::<u16>().ok());
    let back = port.map(|port| format!("http://localhost:{port}/rpc/v1/engines/openrouter/logged-in"));
    let login = host.engine_hub.start_login(&id, back.as_deref()).await.map_err(|e| bad(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({ "login": login })))
}

async fn login_status(Path(login_id): Path<Uuid>, State(host): Host) -> Answer {
    let login = host.engine_hub.login_status(login_id).ok_or_else(|| bad(StatusCode::NOT_FOUND, "That sign-in is over. Start it again."))?;
    Ok(Json(json!({ "login": login })))
}

async fn cancel_login(headers: HeaderMap, Path(login_id): Path<Uuid>, State(host): Host) -> Answer {
    at_home(&headers)?;
    host.engine_hub.cancel_login(login_id);
    Ok(Json(json!({ "ok": true })))
}

#[derive(Deserialize)]
struct CodeBody {
    code: String,
}

async fn submit_code(headers: HeaderMap, Path(login_id): Path<Uuid>, State(host): Host, Json(body): Json<CodeBody>) -> Answer {
    at_home(&headers)?;
    host.engine_hub.submit_login_code(login_id, &body.code).await.map_err(|e| bad(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({ "ok": true })))
}

#[derive(Deserialize)]
struct BackQuery {
    #[serde(default)]
    code: String,
    #[serde(default)]
    state: String,
}

/// The person's own browser, back from OpenRouter. What it shows is Catbot's words only.
async fn openrouter_back(Query(q): Query<BackQuery>, State(host): Host) -> (StatusCode, Html<String>) {
    let (status, said) = match host.engine_hub.openrouter_back(&q.code, &q.state).await {
        Ok(()) => (StatusCode::OK, "Catbot is connected to OpenRouter. You can close this tab.".to_string()),
        Err(why) => (StatusCode::BAD_REQUEST, why),
    };
    let said = said.replace('&', "&amp;").replace('<', "&lt;");
    let page = format!("<!doctype html><meta charset=utf-8><title>Catbot</title><body style=\"font:16px system-ui;margin:4em auto;max-width:32em;text-align:center\"><h1>Catbot</h1><p>{said}</p></body>");
    (status, Html(page))
}

async fn sign_out_plan(headers: HeaderMap, State(host): Host) -> Answer {
    at_home(&headers)?;
    let confirmed = host.engine_hub.sign_out_plan().await.map_err(|e| bad(StatusCode::BAD_REQUEST, e))?;
    let warning = (!confirmed).then_some("Signed out here, but OpenAI didn't confirm it. To end it there too, disconnect catbot in ChatGPT's settings.");
    Ok(Json(json!({ "ok": true, "warning": warning })))
}

#[derive(Deserialize)]
struct UsageQuery {
    days: Option<u32>,
}

async fn usage(Query(q): Query<UsageQuery>, State(host): Host) -> Answer {
    let kept = match &host.engine_usage {
        Some(book) => book.summary(q.days.unwrap_or(30).clamp(1, 366)).map_err(|e| bad(StatusCode::INTERNAL_SERVER_ERROR, e))?,
        None => return Err(bad(StatusCode::SERVICE_UNAVAILABLE, "Catbot can't count usage now. The AIs still work.")),
    };
    let bots: HashMap<String, String> = host.chat_hub.list_bots().unwrap_or_default().into_iter().map(|b| (b.bot_id, b.name)).collect();
    let named = |totals: Vec<engine_usage::Totals>, name: &dyn Fn(&str) -> Option<String>| -> Vec<Value> {
        totals
            .into_iter()
            .map(|t| {
                let name = name(&t.id).unwrap_or_else(|| t.id.clone());
                let mut row = json!(t);
                row["name"] = json!(name);
                row
            })
            .collect()
    };
    let engine_name = |id: &str| host.engine_hub.describe_engine(id, &[]).ok().map(|e| e.name);
    let mut limits: Vec<Value> = host
        .engine_hub
        .limit_lines()
        .await
        .into_iter()
        .map(|l| json!(l))
        .collect();
    let spend_status = host.engine_usage.as_ref().map(|book| {
        for w in book.claude_plan_windows() {
            limits.push(json!(w));
        }
        book.spend_status()
    });
    Ok(Json(json!({
        "bots": named(kept.bots, &|id| bots.get(id).cloned()),
        "engines": named(kept.engines, &engine_name),
        "limits": limits,
        "spend": spend_status,
    })))
}

async fn get_spend_limits(State(host): Host) -> Answer {
    let Some(book) = &host.engine_usage else {
        return Err(bad(StatusCode::SERVICE_UNAVAILABLE, "Usage tracking is unavailable."));
    };
    Ok(Json(json!({ "limits": book.get_limits(), "spend": book.spend_status() })))
}

async fn put_spend_limits(
    headers: HeaderMap,
    State(host): Host,
    Json(body): Json<engine_usage::SpendLimits>,
) -> Answer {
    at_home(&headers)?;
    let Some(book) = &host.engine_usage else {
        return Err(bad(StatusCode::SERVICE_UNAVAILABLE, "Usage tracking is unavailable."));
    };
    let saved = book.set_limits(body).map_err(|e| bad(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(Json(json!({ "ok": true, "limits": saved, "spend": book.spend_status() })))
}

#[cfg(test)]
mod tests {
    use super::*;
    use catbot_foundation::HostConfig;

    #[tokio::test]
    async fn the_routes_answer_and_changes_are_for_the_home_page_only() {
        let dir = tempfile::tempdir().unwrap();
        let host = AssembledHost::boot(HostConfig::isolated_for_test(dir.path()), true, Some(vec![])).unwrap();
        let usage = host.engine_usage.clone().unwrap();
        engine_port::UsageSink::used(&*usage, "ann", "openai", "gpt-5", engine_port::EngineUsage { prompt_tokens: 40, ..Default::default() });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let at = format!("http://{}/rpc/v1", listener.local_addr().unwrap());
        let router = crate::build_router(host.clone());
        tokio::spawn(async move { axum::serve(listener, router).await });
        let http = reqwest::Client::builder().no_proxy().build().unwrap();
        let read = async |path: &str| -> (u16, Value) {
            let answer = http.get(format!("{at}{path}")).send().await.unwrap();
            (answer.status().as_u16(), answer.json().await.unwrap_or_default())
        };
        let (_, used) = read("/usage?days=7").await;
        assert_eq!((used["engines"][0]["name"].as_str(), used["engines"][0]["prompt_tokens"].as_u64(), used["limits"].as_array().map(Vec::len)), (Some("OpenAI API"), Some(40), Some(0)));
        let (_, models) = read("/engines/claude/models").await;
        assert!(models["from"] == "built-in" && models["models"][0]["efforts"][0] == "low", "{models}");
        assert_eq!(read("/engines/kimi/install").await.1["state"], "idle");
        assert_eq!(read("/engines/nobody/models").await.0, 404);
        assert!(read("/engines/claude/latest").await.1["error"].as_str().unwrap().contains("keeps itself up to date"));
        // OpenRouter's way back: only for a log-in under way.
        let back = http.get(format!("{at}/engines/openrouter/logged-in?code=x&state=y")).send().await.unwrap();
        assert!(back.status() == 400 && back.text().await.unwrap().contains("No OpenRouter log-in is under way"));
        let login: Value = http.post(format!("{at}/engines/openrouter/login")).send().await.unwrap().json().await.unwrap();
        assert!(login["login"]["url"].as_str().unwrap().contains("callback_url=http%3A%2F%2Flocalhost%3A"), "{login}");
        for path in ["/engines/kimi/install", "/engines/openrouter/login", "/engines/chatgpt/sign-out"] {
            let stranger = http.post(format!("{at}{path}")).header("origin", "https://evil.example").send().await.unwrap();
            assert_eq!(stranger.status().as_u16(), 403, "{path}");
        }
        host.shutdown().unwrap();
    }
}
