//! Catbot V2 thin host foundation (`host.lifecycle/v1`, `event.bus/v1`).
//!
//! Owns typed configuration, brick registration, dependency and cycle verification,
//! a typed port service container, an internal broadcast event bus, and ordered graceful
//! shutdown. Holds zero feature business logic.

use std::any::{Any, TypeId};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::sync::broadcast;

pub const LIFECYCLE_CONTRACT: &str = "host.lifecycle/v1";
pub const EVENT_BUS_CONTRACT: &str = "event.bus/v1";

/// Typed runtime configuration loaded by `catbot-foundation`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostConfig {
    /// Runtime data directory (`~/.local/share/catbot-v2` on Linux,
    /// `~/Library/Application Support/catbot-v2` on macOS, `%LOCALAPPDATA%\CatbotV2` on Windows,
    /// or `$CATBOT_V2_HOME`).
    pub home_dir: PathBuf,
    /// Loopback address for Home Door (`127.0.0.1` only).
    pub listen_addr: SocketAddr,
    /// Optional Codex Markdown vault path (read-only watch by default).
    pub codex_vault: Option<PathBuf>,
    /// Optional CatbotMemory Markdown vault path.
    pub memory_vault: Option<PathBuf>,
    /// Raw value of `CATBOT_CODEX` environment variable (injected in tests; read from env in `Default`).
    #[serde(default, skip_serializing)]
    pub codex_env: Option<String>,
}

/// The desktop shell, CLI and default configuration must agree and leave V1 on 8788.
pub const DEFAULT_LISTEN: &str = "127.0.0.1:8798";

impl HostConfig {
    /// Platform default data directory under `user_home` when `$CATBOT_V2_HOME` is unset.
    pub fn default_home_dir_for(user_home: &Path) -> PathBuf {
        if cfg!(windows) {
            std::env::var_os("LOCALAPPDATA")
                .filter(|v| !v.is_empty())
                .map(|d| PathBuf::from(d).join("CatbotV2"))
                .unwrap_or_else(|| user_home.join("CatbotV2"))
        } else if cfg!(target_os = "macos") {
            user_home
                .join("Library")
                .join("Application Support")
                .join("catbot-v2")
        } else {
            user_home.join(".local").join("share").join("catbot-v2")
        }
    }
}

impl Default for HostConfig {
    fn default() -> Self {
        let user_home = std::env::var_os("HOME")
            .filter(|v| !v.is_empty())
            .or_else(|| std::env::var_os("USERPROFILE"))
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."));

        let home_dir = std::env::var_os("CATBOT_V2_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| Self::default_home_dir_for(&user_home));

        let codex = user_home.join("VaultCodex");
        let memory = user_home.join("CatbotMemory");

        Self {
            home_dir,
            listen_addr: DEFAULT_LISTEN.parse().expect("valid loopback addr"),
            codex_vault: codex.exists().then_some(codex),
            memory_vault: memory.exists().then_some(memory),
            codex_env: std::env::var("CATBOT_CODEX").ok(),
        }
    }
}

impl HostConfig {
    /// Fully isolated configuration under `root` for tests (`M6`): temp data folder,
    /// temp memory vault, no `~/VaultCodex` discovery, and `codex_env = None`.
    /// Never reads `$HOME`, `$USERPROFILE`, `$LOCALAPPDATA`, or `$CATBOT_CODEX`.
    pub fn isolated_for_test(root: &Path) -> Self {
        Self {
            home_dir: root.join("home"),
            listen_addr: DEFAULT_LISTEN.parse().expect("valid loopback addr"),
            codex_vault: None,
            memory_vault: Some(root.join("memory")),
            codex_env: None,
        }
    }

    pub fn db_path(&self) -> PathBuf {
        self.home_dir.join("catbot_v2.db")
    }

    pub fn backups_dir(&self) -> PathBuf {
        self.home_dir.join("backups")
    }

    pub fn config_path(&self) -> PathBuf {
        self.home_dir.join("config.toml")
    }

    pub fn validate(&self) -> Result<(), FoundationError> {
        if !self.listen_addr.ip().is_loopback() {
            return Err(FoundationError::NonLoopbackListen(self.listen_addr));
        }
        Ok(())
    }

    pub fn load_or_default(home_dir: PathBuf) -> Result<Self, FoundationError> {
        let path = home_dir.join("config.toml");
        if path.exists() {
            let text = std::fs::read_to_string(&path)
                .map_err(|e| FoundationError::ConfigError(e.to_string()))?;
            let mut cfg: Self = toml::from_str(&text)
                .map_err(|e| FoundationError::ConfigError(e.to_string()))?;
            cfg.codex_env = std::env::var("CATBOT_CODEX").ok();
            cfg.validate()?;
            Ok(cfg)
        } else {
            let cfg = Self {
                home_dir,
                ..Self::default()
            };
            cfg.validate()?;
            Ok(cfg)
        }
    }

    pub fn save(&self) -> Result<(), FoundationError> {
        self.validate()?;
        std::fs::create_dir_all(&self.home_dir)
            .map_err(|e| FoundationError::ConfigError(e.to_string()))?;
        let text = toml::to_string_pretty(self)
            .map_err(|e| FoundationError::ConfigError(e.to_string()))?;
        std::fs::write(self.config_path(), text)
            .map_err(|e| FoundationError::ConfigError(e.to_string()))?;
        Ok(())
    }

    pub fn ensure_dirs(&self) -> Result<(), FoundationError> {
        std::fs::create_dir_all(&self.home_dir)
            .map_err(|e| FoundationError::ConfigError(e.to_string()))?;
        std::fs::create_dir_all(self.backups_dir())
            .map_err(|e| FoundationError::ConfigError(e.to_string()))?;
        Ok(())
    }
}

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
    #[error("configuration error: {0}")]
    ConfigError(String),
    #[error("refusing to bind non-loopback address {0}: Home Door must stay on 127.0.0.1")]
    NonLoopbackListen(SocketAddr),
    #[error("duplicate brick id: {0}")]
    DuplicateBrick(String),
    #[error("brick '{brick}' requires missing port '{port}'")]
    MissingRequiredPort { brick: String, port: String },
    #[error("dependency cycle detected involving bricks: {0:?}")]
    DependencyCycle(Vec<String>),
    #[error("brick '{id}' failed during {phase}: {message}")]
    LifecycleFailed {
        id: String,
        phase: &'static str,
        message: String,
    },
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

/// Type-safe service container for narrow Rust port trait objects (`Arc<dyn Port>`) and concrete services.
#[derive(Default, Clone)]
pub struct ServiceContainer {
    services: Arc<RwLock<HashMap<TypeId, Box<dyn Any + Send + Sync>>>>,
}

impl ServiceContainer {
    pub fn insert<T: ?Sized + Send + Sync + 'static>(&self, service: Arc<T>) {
        self.services
            .write()
            .unwrap()
            .insert(TypeId::of::<Arc<T>>(), Box::new(service));
    }

    pub fn get<T: ?Sized + Send + Sync + 'static>(&self) -> Option<Arc<T>> {
        self.services
            .read()
            .unwrap()
            .get(&TypeId::of::<Arc<T>>())
            .and_then(|boxed| boxed.downcast_ref::<Arc<T>>())
            .cloned()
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
        // An answer that streams is hundreds of events in a moment.
        Self::new(EventBus::new(4096))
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
                    dependents
                        .entry(provider.clone())
                        .or_default()
                        .push(id.clone());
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

/// Top-level embeddable headless host combining config, brick registry, services, and event bus.
pub struct Foundation {
    pub config: HostConfig,
    pub registry: BrickRegistry,
    pub services: ServiceContainer,
}

impl Foundation {
    pub fn new(config: HostConfig) -> Result<Self, FoundationError> {
        config.validate()?;
        config.ensure_dirs()?;
        Ok(Self {
            config,
            registry: BrickRegistry::default(),
            services: ServiceContainer::default(),
        })
    }

    pub fn boot(&mut self) -> Result<Vec<String>, FoundationError> {
        let order = self.registry.start_all()?;
        self.registry.event_bus().publish(FoundationEvent {
            topic: "foundation.booted".into(),
            source_brick: "catbot-foundation".into(),
            payload: serde_json::json!({ "order": order }),
        });
        Ok(order)
    }

    pub fn shutdown(&mut self) -> Result<(), FoundationError> {
        self.registry.stop_all()
    }

    pub fn home_dir(&self) -> &Path {
        &self.config.home_dir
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
    fn rejects_dependency_cycles_and_non_loopback_configs() {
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

        let tmp = tempfile::tempdir().unwrap();
        let bad_cfg = HostConfig {
            listen_addr: "0.0.0.0:8788".parse().unwrap(),
            ..HostConfig::isolated_for_test(tmp.path())
        };
        assert!(matches!(
            Foundation::new(bad_cfg),
            Err(FoundationError::NonLoopbackListen(_))
        ));
    }

    #[test]
    fn foundation_boots_headlessly_and_persists_config() {
        let tmp = tempfile::tempdir().unwrap();
        let mut cfg = HostConfig::isolated_for_test(tmp.path());
        cfg.save().unwrap();
        cfg = HostConfig::load_or_default(cfg.home_dir.clone()).unwrap();

        let mut f = Foundation::new(cfg).unwrap();
        f.services.insert(Arc::new("hello-service".to_string()));
        assert_eq!(
            f.services.get::<String>().as_deref().map(String::as_str),
            Some("hello-service")
        );
        f.boot().unwrap();
        f.shutdown().unwrap();
    }

    /// M6 regression: environment discovery (`HOME`, `CATBOT_CODEX`) is tested only
    /// inside a dedicated child process with a synthetic temp `HOME`, never reading the
    /// developer's real `~/VaultCodex` or `~/CatbotMemory`.
    #[test]
    fn m6_env_discovery_in_dedicated_child_process() {
        if std::env::var("CATBOT_TEST_M6_CHILD").as_deref() == Ok("1") {
            let cfg = HostConfig::default();
            let expected_home = PathBuf::from(std::env::var("HOME").unwrap());
            assert_eq!(cfg.home_dir, HostConfig::default_home_dir_for(&expected_home));
            assert_eq!(cfg.codex_vault, Some(expected_home.join("VaultCodex")));
            assert_eq!(cfg.memory_vault, Some(expected_home.join("CatbotMemory")));
            assert_eq!(cfg.codex_env.as_deref(), Some("/synthetic/codex"));
            return;
        }

        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(tmp.path().join("VaultCodex")).unwrap();
        std::fs::create_dir_all(tmp.path().join("CatbotMemory")).unwrap();
        let exe = std::env::current_exe().unwrap();
        let out = std::process::Command::new(exe)
            .args([
                "--exact",
                "tests::m6_env_discovery_in_dedicated_child_process",
                "--nocapture",
            ])
            .env("CATBOT_TEST_M6_CHILD", "1")
            .env("HOME", tmp.path())
            .env("USERPROFILE", tmp.path())
            .env("CATBOT_CODEX", "/synthetic/codex")
            .env_remove("CATBOT_V2_HOME")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "child process env discovery failed:\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
    }

    #[test]
    fn default_home_dir_matches_platform_convention() {
        let base = Path::new("/tmp/example-user");
        let dir = HostConfig::default_home_dir_for(base);
        #[cfg(target_os = "macos")]
        assert_eq!(dir, base.join("Library/Application Support/catbot-v2"));
        #[cfg(all(unix, not(target_os = "macos")))]
        assert_eq!(dir, base.join(".local/share/catbot-v2"));
        #[cfg(windows)]
        assert!(dir.ends_with("CatbotV2"));
    }
}
