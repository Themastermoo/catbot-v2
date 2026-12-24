//! Catbot V2 loopback host server assembly.
//!
//! Assembles the thin foundation and registered bricks in one place and exposes
//! loopback-only health and brick-registry inspection endpoints.

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use axum::{Json, Router, extract::State, routing::get};
use catbot_foundation::{Brick, BrickManifest, BrickRegistry};
use gpu_lease::{GpuLeasePort, InMemoryGpuBroker};
use project_port::{InMemoryProjectHub, ProjectWorkspacePort};
use serde_json::{Value, json};
use sql_ledger::SqlLedger;
use stage_port::WorkspaceLayout;

struct LedgerBrick;
impl Brick for LedgerBrick {
    fn manifest(&self) -> BrickManifest {
        BrickManifest {
            id: "sql-ledger".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            required: true,
            provides: vec![sql_ledger::CONTRACT.into()],
            requires: vec![],
        }
    }
}

struct GpuLeaseBrick;
impl Brick for GpuLeaseBrick {
    fn manifest(&self) -> BrickManifest {
        BrickManifest {
            id: "gpu-lease".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            required: true,
            provides: vec![gpu_lease::CONTRACT.into()],
            requires: vec![],
        }
    }
}

struct ConnectorHostBrick;
impl Brick for ConnectorHostBrick {
    fn manifest(&self) -> BrickManifest {
        BrickManifest {
            id: "connector-host".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            required: false,
            provides: vec![catbot_connector_sdk::CONTRACT.into()],
            requires: vec![gpu_lease::CONTRACT.into(), sql_ledger::CONTRACT.into()],
        }
    }
}

struct ProjectHubBrick;
impl Brick for ProjectHubBrick {
    fn manifest(&self) -> BrickManifest {
        BrickManifest {
            id: "project-hub".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            required: true,
            provides: vec![
                project_port::WORKSPACE_CONTRACT.into(),
                project_port::TASKS_CONTRACT.into(),
            ],
            requires: vec![sql_ledger::CONTRACT.into()],
        }
    }
}

struct ArtifactStageBrick;
impl Brick for ArtifactStageBrick {
    fn manifest(&self) -> BrickManifest {
        BrickManifest {
            id: "artifact-stage".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            required: false,
            provides: vec![
                stage_port::STAGE_CONTRACT.into(),
                stage_port::LAYOUT_CONTRACT.into(),
            ],
            requires: vec![project_port::WORKSPACE_CONTRACT.into()],
        }
    }
}

pub struct HostState {
    pub registry: Mutex<BrickRegistry>,
    pub ledger: Mutex<SqlLedger>,
    pub gpu_broker: Arc<dyn GpuLeasePort>,
    pub project_hub: Arc<dyn ProjectWorkspacePort>,
    pub layout: Mutex<WorkspaceLayout>,
}

/// Builds the default Phase 0/1 minimal foundation assembly in memory or at a SQLite path.
pub fn build_default_registry() -> Result<BrickRegistry, catbot_foundation::FoundationError> {
    let mut reg = BrickRegistry::default();
    reg.register(Arc::new(LedgerBrick))?;
    reg.register(Arc::new(GpuLeaseBrick))?;
    reg.register(Arc::new(ProjectHubBrick))?;
    reg.register(Arc::new(ConnectorHostBrick))?;
    reg.register(Arc::new(ArtifactStageBrick))?;
    reg.start_all()?;
    Ok(reg)
}

pub fn build_router(state: Arc<HostState>) -> Router {
    Router::new()
        .route("/api/health", get(health))
        .route("/api/bricks", get(bricks))
        .with_state(state)
}

async fn health(State(state): State<Arc<HostState>>) -> Json<Value> {
    let count = state.registry.lock().unwrap().manifests().len();
    Json(json!({
        "ok": true,
        "version": env!("CARGO_PKG_VERSION"),
        "bricks": count,
    }))
}

async fn bricks(State(state): State<Arc<HostState>>) -> Json<Value> {
    let list: Vec<Value> = state
        .registry
        .lock()
        .unwrap()
        .manifests()
        .into_iter()
        .map(|(m, st)| {
            json!({
                "id": m.id,
                "version": m.version,
                "required": m.required,
                "provides": m.provides,
                "requires": m.requires,
                "state": st,
            })
        })
        .collect();
    Json(json!({ "bricks": list }))
}

/// Serves Catbot V2 strictly on loopback (`127.0.0.1`).
pub async fn serve(listen: SocketAddr) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    if !listen.ip().is_loopback() {
        return Err(format!("refusing to bind non-loopback address {listen}").into());
    }
    let reg = build_default_registry()?;
    let ledger = SqlLedger::open_in_memory()?;
    let gpu_broker: Arc<dyn GpuLeasePort> = Arc::new(InMemoryGpuBroker::new(vec![]));
    let project_hub: Arc<dyn ProjectWorkspacePort> = Arc::new(InMemoryProjectHub::default());
    let state = Arc::new(HostState {
        registry: Mutex::new(reg),
        ledger: Mutex::new(ledger),
        gpu_broker,
        project_hub,
        layout: Mutex::new(WorkspaceLayout::default()),
    });
    let app = build_router(state);
    let listener = tokio::net::TcpListener::bind(listen).await?;
    axum::serve(listener, app).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_foundation_assembles_and_stops_cleanly() {
        let mut reg = build_default_registry().unwrap();
        assert_eq!(reg.manifests().len(), 5);
        reg.stop_all().unwrap();
    }
}
