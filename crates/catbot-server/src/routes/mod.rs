//! The HTTP routes, one file for each area.

use std::sync::Arc;

use axum::Router;

use crate::assembly::AssembledHost;

pub(crate) mod bot_ops;
mod chat;
mod cloud_drives;
mod desktop;
mod engines;
mod expansions;
mod firefox;
mod local_models;
mod notes;
mod ops;
mod pdfs;
mod pets;
mod projects;
pub use projects::scan_projects_folder;
mod sandbox;
mod team;
pub(crate) mod teams;
mod tools;

pub fn home() -> Router<Arc<AssembledHost>> {
    projects::router()
        .merge(bot_ops::home())
        .merge(chat::home())
        .merge(cloud_drives::home())
        .merge(desktop::home())
        .merge(engines::home())
        .merge(expansions::home())
        .merge(firefox::home())
        .merge(local_models::home())
        .merge(notes::home())
        .merge(ops::home())
        .merge(pdfs::home())
        .merge(pets::home())
        .merge(sandbox::home())
        .merge(team::home())
        .merge(teams::home())
        .merge(tools::home())
}

pub fn remote() -> Router<Arc<AssembledHost>> {
    projects::router()
        .merge(chat::remote())
        .merge(cloud_drives::remote())
        .merge(desktop::remote())
        .merge(engines::remote())
        .merge(expansions::remote())
        .merge(firefox::remote())
        .merge(notes::remote())
        .merge(ops::remote())
        .merge(pdfs::remote())
        .merge(team::remote())
        .merge(teams::remote())
        .merge(tools::remote())
}

/// Served at the remote door without a device's key: each route checks a key of its own.
pub fn public() -> Router<Arc<AssembledHost>> {
    team::public()
}

/// Served at the remote door without a key: published pages, which anyone with the link may see.
pub fn remote_open() -> Router<Arc<AssembledHost>> {
    tools::remote_open()
}
