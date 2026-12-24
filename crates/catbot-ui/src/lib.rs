//! Catbot V2 Composable UI Shell (`ui-shell`, `artifact-stage`).
//!
//! Serves a self-contained, zero-CDN, local-first web/desktop UI featuring:
//! - Stardock Fences-inspired collapsible glass card/widget containers.
//! - Swappable (click or drag header) and drag-resizable 3-panel layout persisted via `/rpc/v1/layout`.
//! - Native Save/Open Projects with checkbox multi-bot/multi-team ownership and in-project tasks.
//! - Live Dual-GPU VRAM Deck, Team Inbox, and SSE event feed (`/stream/v1/events`).
//! - Active sandboxed Artifact & Simulator/Game Stage (`<iframe sandbox="allow-scripts">`).

pub const INDEX_HTML: &str = include_str!("../assets/index.html");
pub const STYLE_CSS: &str = include_str!("../assets/style.css");
pub const APP_JS: &str = include_str!("../assets/app.js");

/// Contract identifier matching `stage-port`.
pub fn stage_contract() -> &'static str {
    stage_port::STAGE_CONTRACT
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embeds_non_empty_local_assets_with_sandboxed_stage() {
        assert!(INDEX_HTML.contains("Catbot V2"));
        assert!(STYLE_CSS.contains(".fence"));
        assert!(APP_JS.contains("/rpc/v1/layout"));
        assert!(APP_JS.contains("sandbox=\"allow-scripts\""));
        assert_eq!(stage_contract(), "stage.embed/v1");
    }
}
