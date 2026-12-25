//! Connected apps, email, skills, secrets, computers and pictures. Adapters only: each handler reads the request, calls a brick, and answers.
//!
//! One file for each area is in `tools/`. Keys, accounts, connections and installs change at the
//! home door only; a paired device reads, and answers what waits for a yes.

use std::sync::Arc;

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::{Json, Router};
use serde_json::json;

use crate::assembly::AssembledHost;

mod apps;
mod blender;
mod computers;
mod mail;
mod pages;
mod pictures;
mod skills;

type Host = Arc<AssembledHost>;

/// What went wrong, in words for the person.
pub(crate) struct Refusal(StatusCode, String);

impl From<String> for Refusal {
    fn from(why: String) -> Self {
        Self(StatusCode::BAD_REQUEST, why)
    }
}

impl IntoResponse for Refusal {
    fn into_response(self) -> Response {
        (self.0, Json(json!({ "error": self.1 }))).into_response()
    }
}

type Answer = Result<Json<serde_json::Value>, Refusal>;

/// An optional brick, or that its feature is off.
fn on<'a, T>(brick: &'a Option<Arc<T>>, feature: &str) -> Result<&'a Arc<T>, Refusal> {
    brick.as_ref().ok_or_else(|| Refusal(StatusCode::SERVICE_UNAVAILABLE, format!("{feature} couldn't start with Catbot. Restart Catbot; its log says why.")))
}

/// Served at the home door.
pub fn home() -> Router<Host> {
    apps::home().merge(mail::home()).merge(pages::home()).merge(skills::home()).merge(pictures::home()).merge(computers::home()).merge(blender::home())
}

/// Served to paired devices too, behind their key. Leave out what only the home computer may do.
pub fn remote() -> Router<Host> {
    apps::remote().merge(mail::remote()).merge(pages::remote()).merge(skills::remote()).merge(pictures::remote()).merge(computers::remote()).merge(blender::remote())
}

/// Served at the remote door without a key.
pub fn remote_open() -> Router<Host> {
    pages::open()
}
