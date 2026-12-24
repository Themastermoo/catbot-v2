//! Catbot V2 Composable UI Shell (`ui-shell`, `artifact-stage`).
//!
//! Serves a self-contained, zero-CDN, local-first web/desktop UI featuring:
//! - Stardock Fences-inspired collapsible glass card/widget containers.
//! - Swappable (click or drag header) and drag-resizable 3-panel layout persisted via `/rpc/v1/layout`.
//! - Native Teams & animated Catbot V1/V2 bot mascots (SVG cats/dogs + 3-pass robot sprite strips).
//! - Native Save/Open Projects with checkbox multi-bot/multi-team ownership and in-project tasks.
//! - Live Dual-GPU VRAM Deck, Team Inbox, and SSE event feed (`/stream/v1/events`).
//! - Active sandboxed Artifact & Simulator/Game Stage (`<iframe sandbox="allow-scripts">`).

pub const INDEX_HTML: &str = include_str!("../assets/index.html");
pub const STYLE_CSS: &str = include_str!("../assets/style.css");
pub const MASCOTS_CSS: &str = include_str!("../assets/mascots.css");
pub const APP_JS: &str = include_str!("../assets/app.js");

/// Embedded 3-pass rendered robot-cat and robot-dog sprite strips (64px & 256px).
pub fn mark_asset(rel_path: &str) -> Option<&'static [u8]> {
    match rel_path.trim_start_matches('/') {
        "marklife_head_base_64.png" => Some(include_bytes!("../assets/marks/marklife_head_base_64.png")),
        "marklife_head_mask_64.png" => Some(include_bytes!("../assets/marks/marklife_head_mask_64.png")),
        "marklife_head_gloss_64.png" => Some(include_bytes!("../assets/marks/marklife_head_gloss_64.png")),
        "marklife_head_base_256.png" => Some(include_bytes!("../assets/marks/marklife_head_base_256.png")),
        "marklife_head_mask_256.png" => Some(include_bytes!("../assets/marks/marklife_head_mask_256.png")),
        "marklife_head_gloss_256.png" => Some(include_bytes!("../assets/marks/marklife_head_gloss_256.png")),
        "marklife_full_base_64.png" => Some(include_bytes!("../assets/marks/marklife_full_base_64.png")),
        "marklife_full_mask_64.png" => Some(include_bytes!("../assets/marks/marklife_full_mask_64.png")),
        "marklife_full_gloss_64.png" => Some(include_bytes!("../assets/marks/marklife_full_gloss_64.png")),
        "marklife_full_base_256.png" => Some(include_bytes!("../assets/marks/marklife_full_base_256.png")),
        "marklife_full_mask_256.png" => Some(include_bytes!("../assets/marks/marklife_full_mask_256.png")),
        "marklife_full_gloss_256.png" => Some(include_bytes!("../assets/marks/marklife_full_gloss_256.png")),
        "dog/marklife_head_base_64.png" => Some(include_bytes!("../assets/marks/dog/marklife_head_base_64.png")),
        "dog/marklife_head_mask_64.png" => Some(include_bytes!("../assets/marks/dog/marklife_head_mask_64.png")),
        "dog/marklife_head_gloss_64.png" => Some(include_bytes!("../assets/marks/dog/marklife_head_gloss_64.png")),
        "dog/marklife_head_base_256.png" => Some(include_bytes!("../assets/marks/dog/marklife_head_base_256.png")),
        "dog/marklife_head_mask_256.png" => Some(include_bytes!("../assets/marks/dog/marklife_head_mask_256.png")),
        "dog/marklife_head_gloss_256.png" => Some(include_bytes!("../assets/marks/dog/marklife_head_gloss_256.png")),
        "dog/marklife_full_base_64.png" => Some(include_bytes!("../assets/marks/dog/marklife_full_base_64.png")),
        "dog/marklife_full_mask_64.png" => Some(include_bytes!("../assets/marks/dog/marklife_full_mask_64.png")),
        "dog/marklife_full_gloss_64.png" => Some(include_bytes!("../assets/marks/dog/marklife_full_gloss_64.png")),
        "dog/marklife_full_base_256.png" => Some(include_bytes!("../assets/marks/dog/marklife_full_base_256.png")),
        "dog/marklife_full_mask_256.png" => Some(include_bytes!("../assets/marks/dog/marklife_full_mask_256.png")),
        "dog/marklife_full_gloss_256.png" => Some(include_bytes!("../assets/marks/dog/marklife_full_gloss_256.png")),
        _ => None,
    }
}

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
        assert!(MASCOTS_CSS.contains(".catbot-mark"));
        assert!(APP_JS.contains("/rpc/v1/layout"));
        assert!(APP_JS.contains("sandbox=\"allow-scripts\""));
        assert!(mark_asset("marklife_head_base_64.png").is_some());
        assert!(mark_asset("dog/marklife_full_gloss_256.png").is_some());
        assert!(mark_asset("../etc/passwd").is_none());
        assert_eq!(stage_contract(), "stage.embed/v1");
    }
}
