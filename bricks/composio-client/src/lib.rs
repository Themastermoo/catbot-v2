//! Apps connected through Composio (`apps.composio/v1`), with the person's own project key.
//!
//! The person ticks which bots get each app. Bots get three tools (find, look at, run), so
//! Catbot sees every tool before it runs: one that only reads runs at once, any other asks.

mod api;
mod provider;
mod store;

pub use provider::{ComposioApps, reads};
pub use store::{ComposioApp, migrations};

pub const CONTRACT: &str = "apps.composio/v1";
pub const DEFAULT_API: &str = "https://backend.composio.dev";
