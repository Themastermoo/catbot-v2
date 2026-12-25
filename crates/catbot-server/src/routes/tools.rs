//! Connected apps, email, skills, secrets, computers and pictures. Adapters only: each handler reads the request, calls a brick, and answers.

use std::sync::Arc;

use axum::Router;

use crate::assembly::AssembledHost;

/// Served at the home door.
pub fn home() -> Router<Arc<AssembledHost>> {
    Router::new()
}

/// Served to paired devices too, behind their key. Leave out what only the home computer may do.
pub fn remote() -> Router<Arc<AssembledHost>> {
    Router::new()
}
