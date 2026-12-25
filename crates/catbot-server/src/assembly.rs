//! Single Foundation assembly point (`assembly.rs`).
//!
//! Binds every concrete brick implementation to its port trait, applies per-block SQLite
//! migrations in dependency order, and starts bricks cleanly before any network door opens.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use agent_team::SqliteAgentTeam;
use approval_desk::ApprovalDesk;
use app_connectors::SqliteAppConnectors;
use approval_gate::SqliteApprovalGate;
use approval_port::ApprovalPort;
use asset_bus::AssetBusPort;
use automation_hub::AutomationHub;
use catbot_foundation::{Brick, BrickManifest, EventBus, Foundation, FoundationError, FoundationEvent, HostConfig};
use chat_hub::{RunnerLinks, RunnerSettings, SqliteChatHub, TurnRunner, TurnRunnerHandle};
use cloud_drivers::CloudProviderConfig;
use computer_drive::ComputerDriveCoordinator;
use connector_host::ConnectorHost;
use drive_targets::{
    DockerSandboxConfig, DockerVirtualDesktopTarget, DriveFrameBuffer, KdeWaylandLiveTarget,
};
use engine_hub::EngineHub;
use gpu_lease::{GpuDevice, GpuLeasePort, InMemoryGpuBroker, discover_local_gpus};
use infer_port::InferencePort;
use local_infer::LocalInferEngine;
use memory_index::{BankScope, SqliteMemoryIndex};
use os_bridge::OsBridge;
use project_hub::SqliteProjectHub;
use project_port::ProjectWorkspacePort;
use remote_door::SqliteRemoteDoor;
use skills_runner::SqliteSkillsRunner;
use sql_ledger::SqlLedger;
use stage_port::WorkspaceLayout;
use team_port::TeamBusPort;
use tool_shelf::{OnDemand, ToolDoor, ToolShelf};
use turn_port::{ApprovalAskPort, ToolProviderPort, TurnRunnerPort};
use voice_engine::{
    KokoroHttpOrCliAdapter, SyntheticTtsDriver, TtsDriver, VoiceEngineCoordinator, VoicePaths,
    VoiceStore, WhisperSttAdapter,
};

use crate::bot_access::BotAccess;
use crate::bot_tools::{AppTools, OsTools, WorkTools};
use crate::chat_link::{ChatLink, DeskLink};
use crate::engine_link::EngineLink;

const LAYOUT_SETTING_KEY: &str = "ui.workspace_layout";
const BOARD_LAYOUT_SETTING_KEY: &str = "ui.board_layout_2d";
const CLOUD_SLOTS_SETTING_KEY: &str = "cloud.provider_slots";
const CHIEF_BOT_SETTING_KEY: &str = "ui.chief_bot_id";

struct LedgerBrick;
impl Brick for LedgerBrick {
    fn manifest(&self) -> BrickManifest {
        BrickManifest {
            id: "sql-ledger".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            required: true,
            provides: vec![
                sql_ledger::CONTRACT.into(),
                sql_ledger::MIGRATE_CONTRACT.into(),
            ],
            requires: vec![],
        }
    }
}

struct ApprovalGateBrick;
impl Brick for ApprovalGateBrick {
    fn manifest(&self) -> BrickManifest {
        BrickManifest {
            id: "approval-gate".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            required: true,
            provides: vec![approval_port::CONTRACT.into()],
            requires: vec![sql_ledger::CONTRACT.into()],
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

struct LocalInferBrick;
impl Brick for LocalInferBrick {
    fn manifest(&self) -> BrickManifest {
        BrickManifest {
            id: "local-infer".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            required: true,
            provides: vec![
                infer_port::CONTRACT.into(),
                local_infer::UTILITY_CONTRACT.into(),
            ],
            requires: vec![sql_ledger::CONTRACT.into(), gpu_lease::CONTRACT.into()],
        }
    }
}

struct MemoryIndexBrick;
impl Brick for MemoryIndexBrick {
    fn manifest(&self) -> BrickManifest {
        BrickManifest {
            id: "memory-index".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            required: true,
            provides: vec![
                memory_index::QUERY_CONTRACT.into(),
                memory_index::MAP_CONTRACT.into(),
            ],
            requires: vec![sql_ledger::CONTRACT.into()],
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
            requires: vec![
                sql_ledger::CONTRACT.into(),
                approval_port::CONTRACT.into(),
                memory_index::QUERY_CONTRACT.into(),
            ],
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
            requires: vec![
                gpu_lease::CONTRACT.into(),
                sql_ledger::CONTRACT.into(),
                approval_port::CONTRACT.into(),
            ],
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
            requires: vec![
                project_port::WORKSPACE_CONTRACT.into(),
                approval_port::CONTRACT.into(),
            ],
        }
    }
}

struct WorkspaceToolsBrick;
impl Brick for WorkspaceToolsBrick {
    fn manifest(&self) -> BrickManifest {
        BrickManifest {
            id: "workspace-tools".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            required: true,
            provides: vec![
                workspace_tools::EXEC_CONTRACT.into(),
                workspace_tools::CHECKPOINT_CONTRACT.into(),
            ],
            requires: vec![approval_port::CONTRACT.into()],
        }
    }
}

struct AgentTeamBrick;
impl Brick for AgentTeamBrick {
    fn manifest(&self) -> BrickManifest {
        BrickManifest {
            id: "agent-team".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            required: true,
            provides: vec![
                team_port::ENVELOPE_CONTRACT.into(),
                team_port::BLACKBOARD_CONTRACT.into(),
                agent_team::INBOX_CONTRACT.into(),
            ],
            requires: vec![sql_ledger::CONTRACT.into(), infer_port::CONTRACT.into()],
        }
    }
}

struct SkillsRunnerBrick;
impl Brick for SkillsRunnerBrick {
    fn manifest(&self) -> BrickManifest {
        BrickManifest {
            id: "skills-runner".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            required: false,
            provides: vec![
                skills_runner::RUN_CONTRACT.into(),
                skills_runner::CATALOG_CONTRACT.into(),
            ],
            requires: vec![
                sql_ledger::CONTRACT.into(),
                approval_port::CONTRACT.into(),
                workspace_tools::EXEC_CONTRACT.into(),
            ],
        }
    }
}

struct VoiceEngineBrick;
impl Brick for VoiceEngineBrick {
    fn manifest(&self) -> BrickManifest {
        BrickManifest {
            id: "voice-engine".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            required: false,
            provides: vec![
                voice_engine::STREAM_CONTRACT.into(),
                voice_engine::ENGINE_CONTRACT.into(),
            ],
            requires: vec![sql_ledger::CONTRACT.into()],
        }
    }
}

struct DriveTargetsBrick;
impl Brick for DriveTargetsBrick {
    fn manifest(&self) -> BrickManifest {
        BrickManifest {
            id: "drive-targets".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            required: false,
            provides: vec!["drive.targets/v1".into()],
            requires: vec![
                computer_drive::SESSION_CONTRACT.into(),
                computer_drive::PERCEIVE_CONTRACT.into(),
                computer_drive::ACTUATE_CONTRACT.into(),
            ],
        }
    }
}

struct AutomationHubBrick;
impl Brick for AutomationHubBrick {
    fn manifest(&self) -> BrickManifest {
        BrickManifest {
            id: "automation-hub".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            required: false,
            provides: vec![
                automation_hub::HUB_CONTRACT.into(),
                automation_hub::CHANNELS_CONTRACT.into(),
            ],
            requires: vec![sql_ledger::CONTRACT.into(), team_port::ENVELOPE_CONTRACT.into()],
        }
    }
}

struct AppConnectorsBrick;
impl Brick for AppConnectorsBrick {
    fn manifest(&self) -> BrickManifest {
        BrickManifest {
            id: "app-connectors".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            required: false,
            provides: vec![
                app_connectors::MCP_CONTRACT.into(),
                app_connectors::PAGES_CONTRACT.into(),
                app_connectors::EMAIL_CONTRACT.into(),
            ],
            requires: vec![sql_ledger::CONTRACT.into(), approval_port::CONTRACT.into()],
        }
    }
}

struct ComputerDriveBrick;
impl Brick for ComputerDriveBrick {
    fn manifest(&self) -> BrickManifest {
        BrickManifest {
            id: "computer-drive".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            required: false,
            provides: vec![
                computer_drive::SESSION_CONTRACT.into(),
                computer_drive::PERCEIVE_CONTRACT.into(),
                computer_drive::ACTUATE_CONTRACT.into(),
            ],
            requires: vec![
                sql_ledger::CONTRACT.into(),
                approval_port::CONTRACT.into(),
                voice_port::CONTRACT.into(),
            ],
        }
    }
}

struct RemoteDoorBrick;
impl Brick for RemoteDoorBrick {
    fn manifest(&self) -> BrickManifest {
        BrickManifest {
            id: "remote-door".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            required: false,
            provides: vec![remote_door::CONTRACT.into()],
            requires: vec![sql_ledger::CONTRACT.into(), approval_port::CONTRACT.into()],
        }
    }
}

struct ChatHubBrick;
impl Brick for ChatHubBrick {
    fn manifest(&self) -> BrickManifest {
        BrickManifest {
            id: "chat-hub".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            required: true,
            provides: vec![chat_hub::CONTRACT.into(), turn_port::RUN_CONTRACT.into()],
            requires: vec![
                sql_ledger::CONTRACT.into(),
                infer_port::CONTRACT.into(),
                memory_index::QUERY_CONTRACT.into(),
                project_port::WORKSPACE_CONTRACT.into(),
                team_port::ENVELOPE_CONTRACT.into(),
                approval_port::CONTRACT.into(),
            ],
        }
    }
}

struct EngineHubBrick;
impl Brick for EngineHubBrick {
    fn manifest(&self) -> BrickManifest {
        BrickManifest {
            id: "engine-hub".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            required: true,
            provides: vec![engine_hub::CONTRACT.into()],
            requires: vec![infer_port::CONTRACT.into()],
        }
    }
}

struct OsBridgeBrick;
impl Brick for OsBridgeBrick {
    fn manifest(&self) -> BrickManifest {
        BrickManifest {
            id: "os-bridge".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            required: true,
            provides: vec![os_bridge::CONTRACT.into()],
            requires: vec![approval_port::CONTRACT.into()],
        }
    }
}

/// A brick with nothing to start or stop by itself.
struct PlainBrick {
    id: &'static str,
    provides: &'static [&'static str],
    requires: &'static [&'static str],
}
impl Brick for PlainBrick {
    fn manifest(&self) -> BrickManifest {
        let words = |list: &[&str]| list.iter().map(|w| w.to_string()).collect();
        BrickManifest {
            id: self.id.into(),
            version: env!("CARGO_PKG_VERSION").into(),
            required: false,
            provides: words(self.provides),
            requires: words(self.requires),
        }
    }
}

/// Fully assembled headless Catbot V2 runtime.
pub struct AssembledHost {
    pub foundation: Mutex<Foundation>,
    pub ledger: Arc<Mutex<SqlLedger>>,
    pub approval_gate: Arc<SqliteApprovalGate>,
    pub gpu_broker: Arc<dyn GpuLeasePort>,
    pub local_infer: Arc<LocalInferEngine>,
    pub engine_hub: Arc<EngineHub>,
    pub os_bridge: Arc<OsBridge>,
    pub approval_desk: Arc<ApprovalDesk>,
    /// Every brick's tools for bots. A brick puts its own here at the start.
    pub tool_shelf: Arc<ToolShelf>,
    pub tool_door: Arc<ToolDoor>,
    pub turn_runner: Arc<TurnRunner>,
    pub bot_access: Arc<BotAccess>,
    chat_link: Arc<ChatLink>,
    bus: EventBus,
    listen_addr: std::net::SocketAddr,
    closing: Arc<std::sync::atomic::AtomicBool>,
    pub home_dir: PathBuf,
    pub memory_index: Arc<SqliteMemoryIndex>,
    pub project_hub: Arc<SqliteProjectHub>,
    pub agent_team: Arc<SqliteAgentTeam>,
    pub skills_runner: Arc<SqliteSkillsRunner>,
    pub connector_host: Arc<ConnectorHost>,
    pub computer_drive: Arc<ComputerDriveCoordinator>,
    pub remote_door: Arc<SqliteRemoteDoor>,
    pub chat_hub: Arc<SqliteChatHub>,
    pub voice_paths: VoicePaths,
    pub voice_engine: Arc<VoiceEngineCoordinator>,
    pub automation_hub: Arc<AutomationHub>,
    pub app_connectors: Arc<SqliteAppConnectors>,
    pub kde_target: Arc<KdeWaylandLiveTarget>,
    pub drive_frame_buffer: Mutex<DriveFrameBuffer>,
    pub cloud_slots: Mutex<Vec<CloudProviderConfig>>,
    pub http_client: reqwest::Client,
    pub studio_endpoint: Mutex<String>,
    pub studio_key: Mutex<Option<String>>,
    pub projects_dir: PathBuf,
    pub layout: Mutex<WorkspaceLayout>,
    pub chief_bot_id: Mutex<Option<String>>,
}

impl AssembledHost {
    /// Boots the complete Catbot V2 foundation on disk (`config.db_path()`) or in memory.
    pub fn boot(
        config: HostConfig,
        in_memory: bool,
        gpus_override: Option<Vec<GpuDevice>>,
    ) -> Result<Arc<Self>, Box<dyn std::error::Error + Send + Sync>> {
        let mut foundation = Foundation::new(config.clone())?;

        // 1. Open SQLite WAL ledger and run migrations in dependency order.
        let ledger = if in_memory {
            SqlLedger::open_in_memory()?
        } else {
            SqlLedger::open_with_backup_dir(&config.db_path(), config.backups_dir())?
        };
        let ledger = Arc::new(Mutex::new(ledger));

        // 2. Construct persistent bricks (each owns and migrates its own SQL block).
        let approval_gate = Arc::new(SqliteApprovalGate::new(Arc::clone(&ledger))?);
        let memory_index = Arc::new(SqliteMemoryIndex::new(Arc::clone(&ledger))?);
        let project_hub = Arc::new(SqliteProjectHub::new(Arc::clone(&ledger))?);
        let agent_team = Arc::new(SqliteAgentTeam::new(Arc::clone(&ledger), 2)?);
        let approval_port: Arc<dyn ApprovalPort> = approval_gate.clone();
        let skills_runner = Arc::new(SqliteSkillsRunner::new(
            Arc::clone(&ledger),
            Arc::clone(&approval_port),
        )?);

        // Register read-only Markdown vaults if configured and present on disk.
        if let Some(ref codex) = config.codex_vault
            && codex.exists()
        {
            let _ = memory_index.register_bank("codex", &BankScope::GlobalReadOnly, codex);
        }
        // The bots' memory vault: the person's, or one in Catbot's own folder.
        let memory_vault = config.memory_vault.clone().unwrap_or_else(|| config.home_dir.join("memory"));
        let memory_vault = memory_index::vault::prepare(&memory_vault, config.codex_vault.as_deref()).is_ok().then_some(memory_vault);
        if let Some(ref mem) = memory_vault {
            let _ = memory_index.register_bank(memory_index::VAULT_BANK, &BankScope::GlobalReadOnly, mem);
        }

        // 3. Build GPU lease broker and dual-GPU local inference engine.
        let gpus = gpus_override.unwrap_or_else(discover_local_gpus);
        let gpu_broker: Arc<dyn GpuLeasePort> = Arc::new(InMemoryGpuBroker::new(gpus));
        let local_infer = Arc::new(LocalInferEngine::new(
            Arc::clone(&ledger),
            Arc::clone(&gpu_broker),
        )?);
        let connector_host = Arc::new(ConnectorHost::new(
            Arc::clone(&ledger),
            Arc::clone(&gpu_broker),
            config.home_dir.join("assets"),
            env!("CARGO_PKG_VERSION").to_string(),
        )?);
        let computer_drive = Arc::new(ComputerDriveCoordinator::new(Arc::clone(&ledger))?);
        let remote_door = Arc::new(SqliteRemoteDoor::new(Arc::clone(&ledger))?);
        let chat_hub = Arc::new(SqliteChatHub::new(Arc::clone(&ledger))?);
        if !in_memory
            && chat_hub.list_teams().map(|t| t.is_empty()).unwrap_or(false)
            && let Ok(home) = std::env::var("HOME")
        {
            let v1_db = std::path::PathBuf::from(home).join(".local/share/catbot/catbot.db");
            if v1_db.is_file() {
                let _ = chat_hub.import_v1_bots(&v1_db);
            }
        }
        let automation_hub = Arc::new(AutomationHub::new(Arc::clone(&ledger))?);
        let app_connectors = Arc::new(SqliteAppConnectors::new(
            Arc::clone(&ledger),
            Arc::clone(&approval_port),
            config.home_dir.join("pages"),
        )?);
        let voice_paths = VoicePaths::default_user_dir();
        {
            let mut guard = ledger.lock().unwrap();
            VoiceStore::apply_migrations(&mut guard)?;
        }
        let voice_inv = voice_paths.probe_inventory();
        let whisper_model = voice_inv
            .whisper_models_ready
            .first()
            .cloned()
            .unwrap_or_else(|| "base.en".into());
        let tts_driver: Arc<dyn TtsDriver> = if voice_inv.kokoro_cli_ready() {
            Arc::new(KokoroHttpOrCliAdapter::new(voice_paths.clone(), None))
        } else {
            Arc::new(SyntheticTtsDriver::default())
        };
        let voice_engine = Arc::new(VoiceEngineCoordinator::new(
            tts_driver,
            Arc::new(WhisperSttAdapter::new(
                voice_paths.clone(),
                whisper_model,
                None,
            )),
        ));
        {
            let guard = ledger.lock().unwrap();
            let _ = voice_engine.sync_from_ledger(&guard);
        }
        // Probe target backends cleanly at boot without failing if Docker/Wayland tools are absent.
        let _ = DockerVirtualDesktopTarget::new(DockerSandboxConfig::default());
        let kde_target = Arc::new(KdeWaylandLiveTarget::new());
        let drive_frame_buffer = Mutex::new(DriveFrameBuffer::new(16));
        let cloud_slots = ledger
            .lock()
            .unwrap()
            .get_setting(CLOUD_SLOTS_SETTING_KEY)
            .ok()
            .flatten()
            .and_then(|s| serde_json::from_str::<Vec<CloudProviderConfig>>(&s).ok())
            .unwrap_or_default();
        let http_client = reqwest::Client::builder()
            .connect_timeout(std::time::Duration::from_secs(5))
            .build()?;
        let studio_endpoint = std::env::var("CATBOT_STUDIO_V2_URL")
            .unwrap_or_else(|_| "http://127.0.0.1:8799".into());
        let studio_key = std::env::var("CATBOT_STUDIO_V2_KEY")
            .ok()
            .filter(|s| !s.is_empty());
        let projects_dir = std::env::var("CATBOT_PROJECTS_DIR")
            .ok()
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                let home = std::env::var("HOME").unwrap_or_else(|_| ".".into());
                PathBuf::from(home).join("Projects")
            });

        // 4. Restore persisted 3-panel WorkspaceLayout and Chief of Staff slot from ledger_settings.
        let layout = ledger
            .lock()
            .unwrap()
            .get_setting(LAYOUT_SETTING_KEY)
            .ok()
            .flatten()
            .and_then(|s| serde_json::from_str::<WorkspaceLayout>(&s).ok())
            .unwrap_or_default();

        let saved_chief = ledger
            .lock()
            .unwrap()
            .get_setting(CHIEF_BOT_SETTING_KEY)
            .ok()
            .flatten();
        let chief_bot_id = match saved_chief {
            // Explicitly saved as empty string -> user cleared Chief of Staff slot.
            Some(s) if s.trim().is_empty() => None,
            Some(s) => Some(s),
            // Never configured yet -> auto-detect from V1 Chief setting, "Chief of Staff" title, or "moxie".
            None => {
                let bots = chat_hub.list_bots().unwrap_or_default();
                let v1_chief = if !in_memory {
                    std::env::var("HOME")
                        .ok()
                        .map(|h| PathBuf::from(h).join(".local/share/catbot/catbot.db"))
                        .and_then(|p| SqliteChatHub::read_v1_chief_slug(&p))
                        .filter(|slug| bots.iter().any(|b| b.bot_id == *slug))
                } else {
                    None
                };
                v1_chief.or_else(|| {
                    bots.iter()
                        .find(|b| {
                            b.title.eq_ignore_ascii_case("chief of staff")
                                || b.bot_id.eq_ignore_ascii_case("moxie")
                        })
                        .map(|b| b.bot_id.clone())
                })
            }
        };

        let engine_hub = Arc::new(EngineHub::new(config.home_dir.clone()));
        let os_bridge = Arc::new(OsBridge::new(Arc::clone(&approval_port)));
        let home_dir = config.home_dir.clone();

        // Chat: questions, tools and turns.
        let bus = foundation.registry.event_bus().clone();
        let approval_desk = Arc::new(ApprovalDesk::new(approval_gate.clone(), Arc::new(DeskLink(bus.clone()))));
        let asks: Arc<dyn ApprovalAskPort> = approval_desk.clone();
        let bot_access = Arc::new(BotAccess {
            hub: chat_hub.clone(),
            projects: project_hub.clone(),
            home: config.home_dir.clone(),
            codex: config.codex_vault.clone(),
            vault: memory_vault,
        });
        let tool_shelf = Arc::new(ToolShelf::new());
        tool_shelf.add(Arc::new(workspace_tools::WorkspaceToolProvider::new(bot_access.clone(), asks.clone())));
        tool_shelf.add(Arc::new(memory_index::MemoryToolProvider::new(memory_index.clone(), bot_access.clone())));
        tool_shelf.add(Arc::new(OsTools { bridge: os_bridge.clone(), asks: asks.clone() }));
        tool_shelf.add(Arc::new(WorkTools { access: bot_access.clone(), team: agent_team.clone() }));
        tool_shelf.add(Arc::new(AppTools { apps: app_connectors.clone(), skills: skills_runner.clone(), asks: asks.clone(), http: http_client.clone() }));
        let tool_door = Arc::new(ToolDoor::new(tool_shelf.clone()));
        let chat_link = Arc::new(ChatLink {
            bus: bus.clone(),
            access: bot_access.clone(),
            assets: connector_host.clone(),
            desk: approval_desk.clone(),
            door: tool_door.clone(),
            address: std::sync::OnceLock::new(),
        });
        let turn_runner = TurnRunner::new(
            chat_hub.clone(),
            RunnerLinks {
                engine: Arc::new(EngineLink::new(engine_hub.clone())),
                tools: tool_shelf.clone(),
                tools_on_demand: Arc::new(OnDemand::new(tool_shelf.clone(), &["workspace-tools"])),
                asks: asks.clone(),
                host: chat_link.clone(),
            },
            RunnerSettings::new(config.home_dir.clone()),
        );
        let runner_port: Arc<dyn TurnRunnerPort> = Arc::new(TurnRunnerHandle(turn_runner.clone()));
        foundation.services.insert(asks);
        foundation.services.insert(runner_port);

        // 5. Register services into the Foundation's typed container.
        let project_port: Arc<dyn ProjectWorkspacePort> = project_hub.clone();
        let infer_port: Arc<dyn InferencePort> = local_infer.clone();
        let team_port: Arc<dyn TeamBusPort> = agent_team.clone();
        let asset_port: Arc<dyn AssetBusPort> = connector_host.clone();
        foundation.services.insert(approval_port);
        foundation.services.insert(project_port);
        foundation.services.insert(infer_port);
        foundation.services.insert(team_port);
        foundation.services.insert(asset_port);
        foundation.services.insert(Arc::clone(&gpu_broker));

        // 6. Register bricks and verify topological dependency graph.
        foundation.registry.register(Arc::new(LedgerBrick))?;
        foundation.registry.register(Arc::new(ApprovalGateBrick))?;
        foundation.registry.register(Arc::new(GpuLeaseBrick))?;
        foundation.registry.register(Arc::new(LocalInferBrick))?;
        foundation.registry.register(Arc::new(MemoryIndexBrick))?;
        foundation.registry.register(Arc::new(ProjectHubBrick))?;
        foundation.registry.register(Arc::new(WorkspaceToolsBrick))?;
        foundation.registry.register(Arc::new(AgentTeamBrick))?;
        foundation.registry.register(Arc::new(SkillsRunnerBrick))?;
        foundation.registry.register(Arc::new(VoiceEngineBrick))?;
        foundation.registry.register(Arc::new(ComputerDriveBrick))?;
        foundation.registry.register(Arc::new(DriveTargetsBrick))?;
        foundation.registry.register(Arc::new(RemoteDoorBrick))?;
        foundation.registry.register(Arc::new(ChatHubBrick))?;
        foundation.registry.register(Arc::new(EngineHubBrick))?;
        foundation.registry.register(Arc::new(OsBridgeBrick))?;
        foundation.registry.register(Arc::new(AutomationHubBrick))?;
        foundation.registry.register(Arc::new(AppConnectorsBrick))?;
        foundation.registry.register(Arc::new(ConnectorHostBrick))?;
        foundation.registry.register(Arc::new(ArtifactStageBrick))?;
        foundation.registry.register(Arc::new(PlainBrick {
            id: "approval-desk",
            provides: &[turn_port::ASK_CONTRACT],
            requires: &[approval_port::CONTRACT],
        }))?;
        foundation.registry.register(Arc::new(PlainBrick {
            id: "tool-shelf",
            provides: &[turn_port::TOOLS_CONTRACT],
            requires: &[],
        }))?;
        foundation.registry.register(Arc::new(PlainBrick { id: "context-fit", provides: &[], requires: &[] }))?;
        foundation.boot()?;

        Ok(Arc::new(Self {
            foundation: Mutex::new(foundation),
            ledger,
            approval_gate,
            gpu_broker,
            local_infer,
            engine_hub,
            os_bridge,
            approval_desk,
            tool_shelf,
            tool_door,
            turn_runner,
            bot_access,
            chat_link,
            bus,
            listen_addr: config.listen_addr,
            closing: Arc::default(),
            home_dir,
            memory_index,
            project_hub,
            agent_team,
            skills_runner,
            connector_host,
            computer_drive,
            remote_door,
            chat_hub,
            voice_paths,
            voice_engine,
            automation_hub,
            app_connectors,
            kde_target,
            drive_frame_buffer,
            cloud_slots: Mutex::new(cloud_slots),
            http_client,
            studio_endpoint: Mutex::new(studio_endpoint),
            studio_key: Mutex::new(studio_key),
            projects_dir,
            layout: Mutex::new(layout),
            chief_bot_id: Mutex::new(chief_bot_id),
        }))
    }

    pub fn save_layout(&self, layout: WorkspaceLayout) -> Result<(), String> {
        let json = serde_json::to_string(&layout).map_err(|e| e.to_string())?;
        self.ledger
            .lock()
            .unwrap()
            .set_setting(LAYOUT_SETTING_KEY, &json)
            .map_err(|e| e.to_string())?;
        *self.layout.lock().unwrap() = layout;
        Ok(())
    }

    pub fn get_board_layout(&self) -> Option<serde_json::Value> {
        self.ledger
            .lock()
            .unwrap()
            .get_setting(BOARD_LAYOUT_SETTING_KEY)
            .ok()
            .flatten()
            .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
    }

    pub fn save_board_layout(&self, board: &serde_json::Value) -> Result<(), String> {
        let json = serde_json::to_string(board).map_err(|e| e.to_string())?;
        self.ledger
            .lock()
            .unwrap()
            .set_setting(BOARD_LAYOUT_SETTING_KEY, &json)
            .map_err(|e| e.to_string())
    }

    pub fn save_cloud_slot(&self, cfg: CloudProviderConfig) -> Result<Vec<CloudProviderConfig>, String> {
        cfg.validate().map_err(|e| e.to_string())?;
        let mut guard = self.cloud_slots.lock().unwrap();
        guard.retain(|c| c.slot_id != cfg.slot_id);
        guard.push(cfg);
        let list = guard.clone();
        drop(guard);
        let json = serde_json::to_string(&list).map_err(|e| e.to_string())?;
        self.ledger
            .lock()
            .unwrap()
            .set_setting(CLOUD_SLOTS_SETTING_KEY, &json)
            .map_err(|e| e.to_string())?;
        Ok(list)
    }

    pub fn get_chief_bot_id(&self) -> Option<String> {
        self.chief_bot_id.lock().unwrap().clone()
    }

    pub fn set_chief_bot_id(&self, bot_id: Option<String>) -> Result<Option<String>, String> {
        let cleaned = bot_id
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        if let Some(ref bid) = cleaned {
            self.chat_hub
                .get_bot(bid)
                .map_err(|_| format!("unknown bot '{bid}'"))?;
        }
        let stored = cleaned.as_deref().unwrap_or("");
        self.ledger
            .lock()
            .unwrap()
            .set_setting(CHIEF_BOT_SETTING_KEY, stored)
            .map_err(|e| e.to_string())?;
        *self.chief_bot_id.lock().unwrap() = cleaned.clone();
        Ok(cleaned)
    }

    pub fn publish(&self, topic: &str, source_brick: &str, payload: serde_json::Value) {
        self.bus.publish(FoundationEvent { topic: topic.into(), source_brick: source_brick.into(), payload });
    }

    /// Once the home door listens: goes on with what waited, and keeps the notes' index fresh.
    pub fn start_chat(self: &Arc<Self>) {
        let _ = self.chat_link.address.set(format!("http://{}", self.listen_addr));
        if let Err(e) = self.turn_runner.resume() {
            eprintln!("catbot: the waiting messages could not be read ({e})");
        }
        let (index, closing) = (self.memory_index.clone(), self.closing.clone());
        std::thread::spawn(move || {
            while !closing.load(std::sync::atomic::Ordering::SeqCst) {
                let _ = index.refresh_all();
                // Half a minute, in short sleeps so that closing doesn't wait for it.
                for _ in 0..60 {
                    if closing.load(std::sync::atomic::Ordering::SeqCst) {
                        return;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(500));
                }
            }
        });
    }

    /// Before shutdown: every question is denied, and running turns stop and are saved.
    pub async fn close_chat(&self) {
        self.closing.store(true, std::sync::atomic::Ordering::SeqCst);
        self.approval_desk.close();
        self.turn_runner.close(std::time::Duration::from_secs(4)).await;
    }

    /// What a bot may find in the notes. A name nobody has gets only what every bot gets.
    pub fn memory_access(&self, bot_id: &str) -> memory_index::MemoryAccess {
        use memory_index::MemoryReaders;
        self.bot_access.access(bot_id).unwrap_or_else(|| memory_index::MemoryAccess {
            bot_id: bot_id.into(),
            note_name: bot_id.into(),
            teams: Vec::new(),
            denied_banks: vec![memory_index::CODEX_BANK.into()],
        })
    }

    /// The tools as the Chief, or the first bot, is offered them.
    pub async fn tools_for_page(&self) -> Vec<turn_port::ToolDef> {
        let bots = self.chat_hub.list_bots().unwrap_or_default();
        let Some(bot) = self.get_chief_bot_id().or_else(|| bots.first().map(|b| b.bot_id.clone())) else { return Vec::new() };
        let ctx = turn_port::ToolContext {
            bot_id: bot,
            thread_id: None,
            turn_id: uuid::Uuid::nil(),
            approval_mode: "plan".into(),
            workspace_dir: self.home_dir.clone(),
        };
        self.tool_shelf.tools(&ctx).await
    }

    pub fn shutdown(&self) -> Result<(), FoundationError> {
        self.foundation.lock().unwrap().shutdown()
    }
}
