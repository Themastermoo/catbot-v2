//! Active Artifact & Simulator Stage contract (`stage.embed/v1`) and 3-panel workspace layout (`ui.layout/v1`).
//!
//! Powers the right-hand side panel for rich artifacts, sandboxed emulators, simulators, and
//! playable project builds (such as games), plus one-click or drag-based swapping and resizing
//! of the left sidebar, middle chat, and right artifact stage panels.

use serde::{Deserialize, Serialize};
use thiserror::Error;
use uuid::Uuid;

pub const STAGE_CONTRACT: &str = "stage.embed/v1";
pub const LAYOUT_CONTRACT: &str = "ui.layout/v1";

/// Where a stage item mounts (side panel today; compact inline chat box in future iterations).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StageSurface {
    SidePanel,
    ChatInlineCard,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SimulatorRuntime {
    Html5Canvas,
    WebAssembly,
    LocalDevPreview,
    VideoStreamFrame,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum StageContent {
    MarkdownDoc { path: String },
    CodeDiff { title: String, diff_ref: String },
    AssetPreview { asset_id: Uuid, mime_type: String },
    LiveSimulator {
        title: String,
        runtime: SimulatorRuntime,
        sandbox_origin: String,
        entry_url: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConsoleLevel {
    Log,
    Warn,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StageConsoleEvent {
    pub stage_id: Uuid,
    pub level: ConsoleLevel,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StageMountRequest {
    pub stage_id: Uuid,
    pub project_id: Option<Uuid>,
    pub surface: StageSurface,
    pub content: StageContent,
}

/// The three primary workspace panels that can swap positions or resize freely.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PanelRole {
    LeftSidebar,
    Chat,
    ArtifactStage,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorkspaceLayout {
    /// Left-to-right display order of the three main panels.
    pub order: [PanelRole; 3],
    /// Normalized fractional widths matching `order` (each >= 0.12, summing to ~1.0).
    pub widths: [f32; 3],
}

impl Default for WorkspaceLayout {
    fn default() -> Self {
        Self {
            order: [PanelRole::LeftSidebar, PanelRole::Chat, PanelRole::ArtifactStage],
            widths: [0.22, 0.43, 0.35],
        }
    }
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum StageError {
    #[error("simulator origin '{0}' conflicts with Catbot host RPC origin '{1}'")]
    UnsafeSandboxOrigin(String, String),
    #[error("simulator entry URL '{0}' must stay on loopback or sandbox scheme")]
    UnsafeEntryUrl(String),
    #[error("invalid panel swap indices ({0}, {1})")]
    InvalidPanelIndex(usize, usize),
    #[error("panel widths must be positive and sum to > 0")]
    InvalidWidths,
}

impl WorkspaceLayout {
    /// Swaps any two panels by slot index (0 = left, 1 = middle, 2 = right) via click or drag.
    pub fn swap_slots(&mut self, a: usize, b: usize) -> Result<(), StageError> {
        if a >= 3 || b >= 3 {
            return Err(StageError::InvalidPanelIndex(a, b));
        }
        self.order.swap(a, b);
        Ok(())
    }

    /// Swaps two panels by role regardless of their current positions.
    pub fn swap_roles(&mut self, first: PanelRole, second: PanelRole) {
        let pos_a = self.order.iter().position(|&r| r == first);
        let pos_b = self.order.iter().position(|&r| r == second);
        if let (Some(a), Some(b)) = (pos_a, pos_b) {
            self.order.swap(a, b);
        }
    }

    /// Resizes panels smoothly with a minimum 12% floor per panel and normalizes to 1.0.
    pub fn resize(&mut self, raw: [f32; 3]) -> Result<(), StageError> {
        if raw.iter().any(|w| !w.is_finite() || *w <= 0.0) {
            return Err(StageError::InvalidWidths);
        }
        let clamped = [raw[0].max(0.12), raw[1].max(0.12), raw[2].max(0.12)];
        let sum = clamped[0] + clamped[1] + clamped[2];
        self.widths = [clamped[0] / sum, clamped[1] / sum, clamped[2] / sum];
        Ok(())
    }
}

/// Validates that embedded simulators/games cannot share Catbot's RPC origin.
pub fn validate_mount(req: &StageMountRequest, catbot_rpc_origin: &str) -> Result<(), StageError> {
    if let StageContent::LiveSimulator {
        sandbox_origin,
        entry_url,
        ..
    } = &req.content
    {
        if sandbox_origin.eq_ignore_ascii_case(catbot_rpc_origin)
            || entry_url.starts_with(catbot_rpc_origin)
        {
            return Err(StageError::UnsafeSandboxOrigin(
                sandbox_origin.clone(),
                catbot_rpc_origin.to_string(),
            ));
        }
        let allowed_scheme = entry_url.starts_with("http://127.0.0.1:")
            || entry_url.starts_with("http://localhost:")
            || entry_url.starts_with("sandbox://");
        if !allowed_scheme {
            return Err(StageError::UnsafeEntryUrl(entry_url.clone()));
        }
    }
    Ok(())
}

pub trait StageEmbedPort: Send + Sync {
    fn mount(&self, req: StageMountRequest) -> Result<(), StageError>;
    fn pop_out_to_side_panel(&self, stage_id: Uuid) -> Result<(), StageError>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn swaps_and_resizes_three_panels_cleanly() {
        let mut layout = WorkspaceLayout::default();
        // Move the live ArtifactStage into the wide center slot and tuck Chat on the right.
        layout.swap_roles(PanelRole::Chat, PanelRole::ArtifactStage);
        assert_eq!(
            layout.order,
            [PanelRole::LeftSidebar, PanelRole::ArtifactStage, PanelRole::Chat]
        );

        layout.resize([0.18, 0.55, 0.27]).unwrap();
        let sum: f32 = layout.widths.iter().sum();
        assert!((sum - 1.0).abs() < 1e-5);

        let serialized = serde_json::to_string(&layout).unwrap();
        let restored: WorkspaceLayout = serde_json::from_str(&serialized).unwrap();
        assert_eq!(restored.order, layout.order);
    }

    #[test]
    fn blocks_simulator_sharing_catbot_rpc_origin() {
        let bad = StageMountRequest {
            stage_id: Uuid::new_v4(),
            project_id: None,
            surface: StageSurface::SidePanel,
            content: StageContent::LiveSimulator {
                title: "Arcade Game".into(),
                runtime: SimulatorRuntime::Html5Canvas,
                sandbox_origin: "http://127.0.0.1:8788".into(),
                entry_url: "http://127.0.0.1:8788/game/index.html".into(),
            },
        };
        assert!(matches!(
            validate_mount(&bad, "http://127.0.0.1:8788"),
            Err(StageError::UnsafeSandboxOrigin(_, _))
        ));

        let good = StageMountRequest {
            stage_id: Uuid::new_v4(),
            project_id: None,
            surface: StageSurface::SidePanel,
            content: StageContent::LiveSimulator {
                title: "Arcade Game".into(),
                runtime: SimulatorRuntime::WebAssembly,
                sandbox_origin: "http://127.0.0.1:9101".into(),
                entry_url: "http://127.0.0.1:9101/index.html".into(),
            },
        };
        assert!(validate_mount(&good, "http://127.0.0.1:8788").is_ok());
    }
}
