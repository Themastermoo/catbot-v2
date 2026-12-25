//! Published pages.

use app_connectors::{AppConnectorError, PAGE_HEADERS};
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::routing::{delete, get};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::json;

use super::{Answer, Host, Refusal};

pub fn home() -> Router<Host> {
    Router::new().route("/rpc/v1/pages", get(list).post(publish)).route("/rpc/v1/pages/{slug}", delete(take_down)).merge(open())
}

pub fn remote() -> Router<Host> {
    Router::new().route("/rpc/v1/pages", get(list)).route("/rpc/v1/pages/{slug}", delete(take_down))
}

/// The pages themselves, for anyone who has the link.
pub fn open() -> Router<Host> {
    Router::new().route("/pages/{slug}", get(serve))
}

fn refusal(e: AppConnectorError) -> Refusal {
    let status = if matches!(e, AppConnectorError::NotFound(_)) { StatusCode::NOT_FOUND } else { StatusCode::BAD_REQUEST };
    Refusal(status, e.to_string())
}

async fn list(State(host): State<Host>) -> Answer {
    Ok(Json(json!({ "pages": host.app_connectors.list_published_pages().map_err(refusal)? })))
}

#[derive(Deserialize)]
struct Publish {
    slug: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    bot_id: String,
    body: String,
}

/// Publishes a page, or changes the one at that address.
async fn publish(State(host): State<Host>, Json(body): Json<Publish>) -> Answer {
    let page = host.app_connectors.publish_page(body.slug, body.title, body.bot_id, body.body).map_err(refusal)?;
    host.tools.changed("stage.page", "app-connectors", json!({ "slug": page.slug, "title": page.title, "bot_id": page.bot_id }));
    Ok(Json(json!({ "url": format!("/pages/{}", page.slug), "page": page })))
}

async fn take_down(State(host): State<Host>, Path(slug): Path<String>) -> Answer {
    host.app_connectors.take_down_page(&slug).map_err(refusal)?;
    host.tools.changed("stage.page", "app-connectors", json!({ "slug": slug, "down": true }));
    Ok(Json(json!({ "removed": slug })))
}

async fn serve(State(host): State<Host>, Path(slug): Path<String>) -> Result<impl IntoResponse, Refusal> {
    let page = host.app_connectors.get_published_page(&slug).map_err(refusal)?;
    Ok((PAGE_HEADERS, page.body))
}
