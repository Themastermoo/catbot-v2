//! Catbot V2 loopback host server assembly.
//!
//! Assembles the thin foundation and registered bricks in one place and exposes
//! loopback-only health and brick-registry inspection endpoints.

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use axum::{Json, Router, extract::State, routing::get};
use catbot_foundation::{Brick, BrickManifest, BrickRegistry};
use gpu_lease::{GpuLeasePort, InMemoryGpuBroker};
use serde_json::{Value, json};
use sql_ledger::SqlLedger;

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

pub struct HostState {
    pub registry: Mutex<BrickRegistry>,
    pub ledger: Mutex<SqlLedger>,
    pub gpu_broker: Arc<dyn GpuLeasePort>,
}

/// Builds the default Phase 0/1 minimal foundation assembly in memory or at a SQLite path.
pub fn build_default_registry() -> Result<BrickRegistry, catbot_foundation::FoundationError> {
    let mut reg = BrickRegistry::default();
    reg.register(Arc::new(LedgerBrick))?;
    reg.register(Arc::new(GpuLeaseBrick))?;
    reg.register(Arc::new(ConnectorHostBrick))?;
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
    let state = Arc::new(HostState {
        registry: Mutex::new(reg),
        ledger: Mutex::new(ledger),
        gpu_broker,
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
        assert_eq!(reg.manifests().len(), 3);
        reg.stop_all().unwrap();
    }
}
