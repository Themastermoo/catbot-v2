//! Connected apps: MCP servers and Composio.

use axum::extract::{Path, Query, State};
use axum::routing::{get, patch, post, put};
use axum::{Json, Router};
use mcp_client::{McpApps, ServerChange};
use serde::Deserialize;
use serde_json::json;

use super::{Answer, Host, on};

pub fn home() -> Router<Host> {
    Router::new()
        .route("/rpc/v1/mcp/servers", get(list).post(add))
        .route("/rpc/v1/mcp/servers/{id}", patch(change).delete(remove))
        .route("/rpc/v1/mcp/servers/{id}/bots", put(set_bots))
        .route("/rpc/v1/mcp/servers/{id}/probe", post(probe))
        .route("/rpc/v1/composio", get(composio).put(composio_key).delete(composio_forget))
        .route("/rpc/v1/composio/toolkits", get(toolkits))
        .route("/rpc/v1/composio/connect", post(connect))
        .route("/rpc/v1/composio/apps/{toolkit}", put(composio_bots).delete(composio_remove))
        .route("/rpc/v1/composio/accounts/{id}", axum::routing::delete(composio_account))
}

pub fn remote() -> Router<Host> {
    Router::new().route("/rpc/v1/mcp/servers", get(list)).route("/rpc/v1/composio", get(composio))
}

fn mcp(host: &Host) -> Result<&std::sync::Arc<McpApps>, super::Refusal> {
    on(&host.tools.mcp, "Connected apps")
}

fn told(host: &Host) {
    host.tools.changed("apps.changed", "mcp-client", json!({}));
}

async fn list(State(host): State<Host>) -> Answer {
    Ok(Json(json!({ "servers": mcp(&host)?.servers.list()? })))
}

#[derive(Deserialize)]
struct Add {
    /// Made from the name when left out.
    server_id: Option<String>,
    #[serde(flatten)]
    change: ServerChange,
}

/// Adds an app, or changes the one with that id, and asks it at once what it offers.
async fn add(State(host): State<Host>, Json(body): Json<Add>) -> Answer {
    let id = body.server_id.map(|i| i.trim().to_string()).filter(|i| !i.is_empty()).unwrap_or_else(|| uuid::Uuid::new_v4().simple().to_string()[..12].to_string());
    mcp(&host)?.servers.save(&id, body.change)?;
    let server = mcp(&host)?.test(&id).await?;
    told(&host);
    Ok(Json(json!({ "server": server })))
}

async fn change(State(host): State<Host>, Path(id): Path<String>, Json(body): Json<ServerChange>) -> Answer {
    let apps = mcp(&host)?;
    apps.servers.get(&id)?;
    let same = body.transport.is_none() && body.target.is_none() && body.args.is_none() && body.env.is_none() && body.env_vars.is_none() && body.headers.is_none();
    let mut server = apps.servers.save(&id, body)?;
    // Reached another way, or switched on again: ask it afresh. Switched off: its command stops.
    if !server.enabled {
        apps.close(&id).await;
    } else if !same || server.problem.is_some() {
        server = apps.test(&id).await?;
    }
    told(&host);
    Ok(Json(json!({ "server": server })))
}

async fn remove(State(host): State<Host>, Path(id): Path<String>) -> Answer {
    mcp(&host)?.servers.remove(&id)?;
    mcp(&host)?.close(&id).await;
    told(&host);
    Ok(Json(json!({ "removed": id })))
}

#[derive(Deserialize)]
struct Bots {
    bot_ids: Vec<String>,
}

async fn set_bots(State(host): State<Host>, Path(id): Path<String>, Json(body): Json<Bots>) -> Answer {
    let apps = mcp(&host)?;
    apps.servers.get(&id)?;
    let server = apps.servers.save(&id, ServerChange { bot_ids: Some(body.bot_ids), ..Default::default() })?;
    told(&host);
    Ok(Json(json!({ "server": server })))
}

async fn probe(State(host): State<Host>, Path(id): Path<String>) -> Answer {
    let server = mcp(&host)?.test(&id).await?;
    told(&host);
    match &server.problem {
        Some(why) => Err(why.clone().into()),
        None => Ok(Json(json!({ "tools": server.tools, "server": server }))),
    }
}

// ---- Composio ----

const COMPOSIO: &str = "Composio";

async fn composio(State(host): State<Host>) -> Answer {
    Ok(Json(on(&host.tools.composio, COMPOSIO)?.view().await?))
}

#[derive(Deserialize)]
struct Key {
    key: String,
}

async fn composio_key(State(host): State<Host>, Json(body): Json<Key>) -> Answer {
    on(&host.tools.composio, COMPOSIO)?.connect_key(&body.key).await?;
    told(&host);
    composio(State(host)).await
}

async fn composio_forget(State(host): State<Host>) -> Answer {
    on(&host.tools.composio, COMPOSIO)?.forget_key()?;
    told(&host);
    composio(State(host)).await
}

#[derive(Deserialize)]
struct Search {
    #[serde(default)]
    search: String,
}

async fn toolkits(State(host): State<Host>, Query(q): Query<Search>) -> Answer {
    Ok(Json(json!({ "toolkits": on(&host.tools.composio, COMPOSIO)?.toolkits(&q.search).await? })))
}

#[derive(Deserialize)]
struct Connect {
    toolkit: String,
    name: Option<String>,
    alias: Option<String>,
}

async fn connect(State(host): State<Host>, Json(body): Json<Connect>) -> Answer {
    let page = on(&host.tools.composio, COMPOSIO)?.connect_app(&body.toolkit, body.name.as_deref(), body.alias.as_deref()).await?;
    told(&host);
    Ok(Json(page))
}

async fn composio_bots(State(host): State<Host>, Path(toolkit): Path<String>, Json(body): Json<Bots>) -> Answer {
    on(&host.tools.composio, COMPOSIO)?.set_bots(&toolkit, &body.bot_ids)?;
    told(&host);
    composio(State(host)).await
}

async fn composio_remove(State(host): State<Host>, Path(toolkit): Path<String>) -> Answer {
    on(&host.tools.composio, COMPOSIO)?.remove_app(&toolkit).await?;
    told(&host);
    composio(State(host)).await
}

async fn composio_account(State(host): State<Host>, Path(id): Path<String>) -> Answer {
    on(&host.tools.composio, COMPOSIO)?.remove_account(&id).await?;
    told(&host);
    composio(State(host)).await
}
