//! The HTTP routes, one file for each area.

use std::sync::Arc;

use axum::Router;

use crate::assembly::AssembledHost;

mod chat;
mod engines;
mod team;
mod tools;

pub fn home() -> Router<Arc<AssembledHost>> {
    chat::home().merge(engines::home()).merge(team::home()).merge(tools::home())
}

pub fn remote() -> Router<Arc<AssembledHost>> {
    chat::remote().merge(engines::remote()).merge(team::remote()).merge(tools::remote())
}
