//! Catbot V2 thin host foundation.
//!
//! Owns startup, brick registration, dependency and cycle verification, a typed event bus,
//! and graceful shutdown in reverse startup order. Holds zero feature business logic.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::sync::broadcast;

/// Lifecycle state of a registered brick.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum BrickState {
    Registered,
    Running,
    Disabled,
    Stopped,
}

/// Static declaration of one brick's identity, contracts, and dependencies.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrickManifest {
    pub id: String,
    pub version: String,
    pub required: bool,
    pub provides: Vec<String>,
    pub requires: Vec<String>,
}

/// Host-wide typed event emitted on the internal foundation bus.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FoundationEvent {
    pub topic: String,
    pub source_brick: String,
    pub payload: serde_json::Value,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum FoundationError {
    #[error("duplicate brick id: {0}")]
    DuplicateBrick(String),
    #[error("brick '{brick}' requires missing port '{port}'")]
    MissingRequiredPort { brick: String, port: String },
    #[error("dependency cycle detected involving bricks: {0:?}")]
    DependencyCycle(Vec<String>),
    #[error("brick '{id}' failed during {phase}: {message}")]
    LifecycleFailed { id: String, phase: &'static str, message: String },
}

/// Narrow lifecycle contract implemented by every brick mounted into the foundation.
pub trait Brick: Send + Sync {
    fn manifest(&self) -> BrickManifest;
    fn start(&self) -> Result<(), String> {
        Ok(())
    }
    fn stop(&self) -> Result<(), String> {
        Ok(())
    }
}

/// Broadcast event bus owned by the foundation.
#[derive(Clone)]
pub struct EventBus {
    tx: broadcast::Sender<FoundationEvent>,
}

impl EventBus {
    pub fn new(capacity: usize) -> Self {
        let (tx, _) = broadcast::channel(capacity.max(16));
        Self { tx }
    }

    pub fn publish(&self, event: FoundationEvent) -> usize {
        self.tx.send(event).unwrap_or(0)
    }

    pub fn subscribe(&self) -> broadcast::Receiver<FoundationEvent> {
        self.tx.subscribe()
    }
}

/// Validates and orchestrates all bricks registered in a host foundation.
pub struct BrickRegistry {
    bricks: BTreeMap<String, Arc<dyn Brick>>,
    states: HashMap<String, BrickState>,
    startup_order: Vec<String>,
    bus: EventBus,
}

impl Default for BrickRegistry {
    fn default() -> Self {
        Self::new(EventBus::new(256))
    }
}

impl BrickRegistry {
    pub fn new(bus: EventBus) -> Self {
        Self {
            bricks: BTreeMap::new(),
            states: HashMap::new(),
            startup_order: Vec::new(),
            bus,
        }
    }

    pub fn event_bus(&self) -> &EventBus {
        &self.bus
    }

    pub fn register(&mut self, brick: Arc<dyn Brick>) -> Result<(), FoundationError> {
        let id = brick.manifest().id;
        if self.bricks.contains_key(&id) {
            return Err(FoundationError::DuplicateBrick(id));
        }
        self.bricks.insert(id.clone(), brick);
        self.states.insert(id, BrickState::Registered);
        Ok(())
    }

    /// Computes a deterministic topological startup order.
    ///
    /// Missing ports disable optional bricks while failing fast for required bricks.
    pub fn resolve_order(&mut self) -> Result<Vec<String>, FoundationError> {
        let manifests: BTreeMap<String, BrickManifest> = self
            .bricks
            .iter()
            .map(|(id, b)| (id.clone(), b.manifest()))
            .collect();

        let mut port_owners: HashMap<String, String> = HashMap::new();
        for (id, m) in &manifests {
            for port in &m.provides {
                port_owners.insert(port.clone(), id.clone());
            }
        }

        // Disable optional bricks with unsatisfied requirements; error on required bricks.
        let mut active: HashSet<String> = manifests.keys().cloned().collect();
        loop {
            let mut disabled_any = false;
            let current_ports: HashMap<String, String> = port_owners
                .iter()
                .filter(|(_, owner)| active.contains(*owner))
                .map(|(p, o)| (p.clone(), o.clone()))
                .collect();

            let ids: Vec<String> = active.iter().cloned().collect();
            for id in ids {
                let m = &manifests[&id];
                for req in &m.requires {
                    if !current_ports.contains_key(req) {
                        if m.required {
                            return Err(FoundationError::MissingRequiredPort {
                                brick: id.clone(),
                                port: req.clone(),
                            });
                        }
                        active.remove(&id);
                        self.states.insert(id.clone(), BrickState::Disabled);
                        disabled_any = true;
                        break;
                    }
                }
            }
            if !disabled_any {
                break;
            }
        }

        let mut indegree: BTreeMap<String, usize> = BTreeMap::new();
        let mut dependents: HashMap<String, Vec<String>> = HashMap::new();
        for id in &active {
            indegree.insert(id.clone(), 0);
        }

        for id in &active {
            let m = &manifests[id];
            let mut seen_deps = HashSet::new();
            for req in &m.requires {
                if let Some(provider) = port_owners.get(req)
                    && provider != id
                    && active.contains(provider)
                    && seen_deps.insert(provider.clone())
                {
                    *indegree.entry(id.clone()).or_insert(0) += 1;
                    dependents.entry(provider.clone()).or_default().push(id.clone());
                }
            }
        }

        let mut queue: VecDeque<String> = indegree
            .iter()
            .filter_map(|(id, &deg)| if deg == 0 { Some(id.clone()) } else { None })
            .collect();

        let mut order = Vec::with_capacity(active.len());
        while let Some(id) = queue.pop_front() {
            order.push(id.clone());
            if let Some(next_list) = dependents.get(&id) {
                let mut sorted_next = next_list.clone();
                sorted_next.sort();
                for next in sorted_next {
                    if let Some(deg) = indegree.get_mut(&next) {
                        *deg -= 1;
                        if *deg == 0 {
                            queue.push_back(next);
                        }
                    }
                }
            }
        }

        if order.len() != active.len() {
            let mut stuck: Vec<String> = active
                .into_iter()
                .filter(|id| !order.contains(id))
                .collect();
            stuck.sort();
            return Err(FoundationError::DependencyCycle(stuck));
        }

        self.startup_order = order.clone();
        Ok(order)
    }

    pub fn start_all(&mut self) -> Result<Vec<String>, FoundationError> {
        let order = self.resolve_order()?;
        for id in &order {
            let brick = Arc::clone(&self.bricks[id]);
            if let Err(message) = brick.start() {
                return Err(FoundationError::LifecycleFailed {
                    id: id.clone(),
                    phase: "start",
                    message,
                });
            }
            self.states.insert(id.clone(), BrickState::Running);
            self.bus.publish(FoundationEvent {
                topic: "foundation.brick.started".into(),
                source_brick: id.clone(),
                payload: serde_json::json!({ "brick": id }),
            });
        }
        Ok(order)
    }

    pub fn stop_all(&mut self) -> Result<(), FoundationError> {
        let reverse: Vec<String> = self.startup_order.iter().rev().cloned().collect();
        for id in reverse {
            if self.states.get(&id) == Some(&BrickState::Running) {
                let brick = Arc::clone(&self.bricks[&id]);
                if let Err(message) = brick.stop() {
                    return Err(FoundationError::LifecycleFailed {
                        id,
                        phase: "stop",
                        message,
                    });
                }
                self.states.insert(id.clone(), BrickState::Stopped);
                self.bus.publish(FoundationEvent {
                    topic: "foundation.brick.stopped".into(),
                    source_brick: id.clone(),
                    payload: serde_json::json!({ "brick": id }),
                });
            }
        }
        Ok(())
    }

    pub fn state(&self, id: &str) -> Option<BrickState> {
        self.states.get(id).copied()
    }

    pub fn manifests(&self) -> Vec<(BrickManifest, BrickState)> {
        self.bricks
            .iter()
            .map(|(id, b)| {
                let st = self.states.get(id).copied().unwrap_or(BrickState::Registered);
                (b.manifest(), st)
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    struct DummyBrick {
        manifest: BrickManifest,
        log: Arc<Mutex<Vec<String>>>,
    }

    impl Brick for DummyBrick {
        fn manifest(&self) -> BrickManifest {
            self.manifest.clone()
        }

        fn start(&self) -> Result<(), String> {
            self.log.lock().unwrap().push(format!("start:{}", self.manifest.id));
            Ok(())
        }

        fn stop(&self) -> Result<(), String> {
            self.log.lock().unwrap().push(format!("stop:{}", self.manifest.id));
            Ok(())
        }
    }

    #[test]
    fn starts_in_dependency_order_and_stops_in_reverse() {
        let log = Arc::new(Mutex::new(Vec::new()));
        let mut reg = BrickRegistry::default();
        reg.register(Arc::new(DummyBrick {
            manifest: BrickManifest {
                id: "consumer".into(),
                version: "0.1.0".into(),
                required: true,
                provides: vec!["ui.rpc/v1".into()],
                requires: vec!["sql.pool/v1".into()],
            },
            log: Arc::clone(&log),
        }))
        .unwrap();
        reg.register(Arc::new(DummyBrick {
            manifest: BrickManifest {
                id: "sql-ledger".into(),
                version: "0.1.0".into(),
                required: true,
                provides: vec!["sql.pool/v1".into()],
                requires: vec![],
            },
            log: Arc::clone(&log),
        }))
        .unwrap();

        let order = reg.start_all().unwrap();
        assert_eq!(order, vec!["sql-ledger", "consumer"]);
        reg.stop_all().unwrap();
        assert_eq!(
            *log.lock().unwrap(),
            vec!["start:sql-ledger", "start:consumer", "stop:consumer", "stop:sql-ledger"]
        );
    }

    #[test]
    fn disables_optional_brick_when_dependency_is_absent() {
        let log = Arc::new(Mutex::new(Vec::new()));
        let mut reg = BrickRegistry::default();
        reg.register(Arc::new(DummyBrick {
            manifest: BrickManifest {
                id: "optional-feature".into(),
                version: "0.1.0".into(),
                required: false,
                provides: vec!["extra/v1".into()],
                requires: vec!["missing/v1".into()],
            },
            log: Arc::clone(&log),
        }))
        .unwrap();

        let order = reg.start_all().unwrap();
        assert!(order.is_empty());
        assert_eq!(reg.state("optional-feature"), Some(BrickState::Disabled));
    }

    #[test]
    fn rejects_dependency_cycles() {
        let log = Arc::new(Mutex::new(Vec::new()));
        let mut reg = BrickRegistry::default();
        reg.register(Arc::new(DummyBrick {
            manifest: BrickManifest {
                id: "a".into(),
                version: "0.1.0".into(),
                required: true,
                provides: vec!["p.a/v1".into()],
                requires: vec!["p.b/v1".into()],
            },
            log: Arc::clone(&log),
        }))
        .unwrap();
        reg.register(Arc::new(DummyBrick {
            manifest: BrickManifest {
                id: "b".into(),
                version: "0.1.0".into(),
                required: true,
                provides: vec!["p.b/v1".into()],
                requires: vec!["p.a/v1".into()],
            },
            log: Arc::clone(&log),
        }))
        .unwrap();

        let err = reg.start_all().unwrap_err();
        assert_eq!(err, FoundationError::DependencyCycle(vec!["a".into(), "b".into()]));
    }
}
