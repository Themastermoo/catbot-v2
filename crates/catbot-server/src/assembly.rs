//! Single Foundation assembly point (`assembly.rs`).
//!
//! Binds every concrete brick implementation to its port trait, applies per-block SQLite
//! migrations in dependency order, and starts bricks cleanly before any network door opens.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};

use agent_team::SqliteAgentTeam;
use approval_desk::ApprovalDesk;
use app_connectors::SqliteAppConnectors;
use approval_gate::SqliteApprovalGate;
use approval_port::ApprovalPort;
use asset_bus::AssetBusPort;
use catbot_foundation::{Brick, BrickManifest, EventBus, Foundation, FoundationError, FoundationEvent, HostConfig};
use chat_hub::{RunnerLinks, RunnerSettings, SqliteChatHub, TurnRunner, TurnRunnerHandle};
use codex_starter::{CodexChoice, CodexSource, CodexStarterPort, ResolveInputs, SavedCodex, StarterCodex};
use computer_drive::ComputerDriveCoordinator;
use connector_host::ConnectorHost;
use crew_port::{News, NewsKind, NewsPort};
use drive_targets::{
    DockerSandboxConfig, DockerVirtualDesktopTarget, DriveFrameBuffer, KdeWaylandLiveTarget,
};
use engine_hub::{EngineHub, Homes, HubParts};
use engine_usage::EngineUsageBook;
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

use crate::bot_access::{BotAccess, PinnedCodex};
use crate::bot_tools::{OsTools, WorkTools};
use crate::chat_link::{ChatLink, DeskLink, pictures_for_the_door};
use crate::engine_link::EngineLink;
/// The first call in every `main` that boots this host. True: this process was only the helper that
/// carries an AI program's questions, and is done. Without it, account programs can't ask.
pub use engine_bridge::run_if_asked as run_helper_if_asked;
use crate::mail_watch::{self, MailWatch};
use crate::team_desk::{TeamDesk, TeamParts};
use crate::team_links::HostSteer;
use crate::tool_wiring::{Around, ToolBricks, pictures::ClaudeOnce};

const LAYOUT_SETTING_KEY: &str = "ui.workspace_layout";
const BOARD_LAYOUT_SETTING_KEY: &str = "ui.board_layout_2d";
const CHIEF_BOT_SETTING_KEY: &str = "ui.chief_bot_id";
const PROJECTS_DIR_SETTING_KEY: &str = "projects.root_dir";
const CODEX_PATH_SETTING_KEY: &str = "codex.path";
const CODEX_SOURCE_SETTING_KEY: &str = "codex.source";
const CODEX_STARTER_ID_SETTING_KEY: &str = "codex.starter_id";
const CODEX_MANAGED_LINK_SETTING_KEY: &str = "codex.managed_link_target";
const CODEX_LINK_CREATED_BY_CATBOT_KEY: &str = "codex.link_created_by_catbot";
const CODEX_NOTICE_SETTING_KEY: &str = "codex.notice_key";
const CODEX_PROBLEM_INBOX_KEY: &str = "codex:problem";

/// Current Codex location, source, and any startup warning logged during boot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodexState {
    pub path: Option<PathBuf>,
    pub source: CodexSource,
    pub startup_log: Option<String>,
}

pub fn current_user_home() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .or_else(|| std::env::var_os("USERPROFILE").filter(|v| !v.is_empty()))
        .map(PathBuf::from)
}

/// Resolves Catbot V1's data directory across Windows (`%LOCALAPPDATA%\Catbot`), macOS, and Linux
/// (`$XDG_DATA_HOME/catbot` or `~/.local/share/catbot`), preferring whichever candidate actually
/// contains `catbot.db`.
pub fn default_v1_data_dir() -> PathBuf {
    let mut candidates = Vec::new();
    for env_key in ["CATBOT_HOME", "CATBOT_DATA_DIR"] {
        if let Some(v) = std::env::var_os(env_key).filter(|v| !v.is_empty()) {
            candidates.push(PathBuf::from(v));
        }
    }
    if cfg!(windows) {
        if let Some(local) = std::env::var_os("LOCALAPPDATA").filter(|v| !v.is_empty()) {
            candidates.push(PathBuf::from(local).join("Catbot"));
        }
        if let Some(roaming) = std::env::var_os("APPDATA").filter(|v| !v.is_empty()) {
            candidates.push(PathBuf::from(roaming).join("Catbot"));
        }
        if let Some(home) = current_user_home() {
            candidates.push(home.join(".local").join("share").join("catbot"));
        }
    } else {
        if let Some(xdg) = std::env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty()) {
            candidates.push(PathBuf::from(xdg).join("catbot"));
        }
        if let Some(home) = current_user_home() {
            if cfg!(target_os = "macos") {
                candidates.push(home.join("Library").join("Application Support").join("Catbot"));
            }
            candidates.push(home.join(".local").join("share").join("catbot"));
        }
    }
    if let Some(found) = candidates.iter().find(|dir| dir.join("catbot.db").is_file()) {
        return found.clone();
    }
    candidates
        .into_iter()
        .next()
        .unwrap_or_else(|| PathBuf::from(".local").join("share").join("catbot"))
}

/// Resolves Catbot V1's `catbot.db` path for the current OS.
pub fn default_v1_db_path() -> PathBuf {
    default_v1_data_dir().join("catbot.db")
}

/// Validates a candidate Codex root directory (`M3`, `REQ-CXS-031`–`033`, `042`).
///
/// Used identically by Settings (`POST /rpc/v1/settings/codex`), saved choices at boot, and
/// `CATBOT_CODEX`. Rejects:
/// - empty or relative paths, or paths that fail to `canonicalize()` (no raw fallback)
/// - `/` (or filesystem roots) and system directories (`/etc`, `/var`, `/usr`, `/proc`, `/sys`, `/dev`, `/boot`, `/root`)
/// - the user's home directory itself and any of its ancestors
/// - credential/config directories under the user's home (`~/.ssh`, `~/.gnupg`, `~/.config`, `~/.aws`, etc.)
/// - Catbot's data directory (`home_dir`), its ancestors, and anything inside it (bot workspaces,
///   database, keys, assets, backups) EXCEPT the explicitly verified owned starter folder
///   (`<home_dir>/VaultCodex`) when `allow_starter` is true
/// - anything overlapping `memory_vault`
pub fn validate_codex_root(
    candidate: &Path,
    home_dir: &Path,
    memory_vault: Option<&Path>,
    user_home: Option<&Path>,
    allow_starter: bool,
) -> Result<PathBuf, String> {
    validate_codex_root_with_starter(candidate, home_dir, memory_vault, user_home, allow_starter, None)
}

/// Validates a candidate Codex root directory with optional ledger starter-id verification (`M1`, `M3`).
pub fn validate_codex_root_with_starter(
    candidate: &Path,
    home_dir: &Path,
    memory_vault: Option<&Path>,
    user_home: Option<&Path>,
    allow_starter: bool,
    expected_starter_id: Option<&str>,
) -> Result<PathBuf, String> {
    let raw = candidate.to_string_lossy();
    if raw.trim().is_empty() {
        return Err("Choose a folder path.".into());
    }
    if !candidate.is_absolute() {
        return Err("Choose a full folder path.".into());
    }
    let meta = candidate
        .symlink_metadata()
        .map_err(|e| format!("Could not inspect folder {}: {e}", candidate.display()))?;
    if meta.file_type().is_symlink() {
        return Err(format!("Refusing symlink as Codex folder: {}", candidate.display()));
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
            return Err(format!("Refusing reparse point as Codex folder: {}", candidate.display()));
        }
    }
    if !meta.is_dir() {
        return Err(format!("Not a folder: {}", candidate.display()));
    }
    let canon = candidate
        .canonicalize()
        .map_err(|e| format!("Could not resolve folder {}: {e}", candidate.display()))?;
    if !canon.is_dir() {
        return Err(format!("Not a folder: {}", canon.display()));
    }

    // Explicitly allow the starter folder `<home_dir>/VaultCodex` when owned:
    // - Verifying marker (matching `expected_starter_id` if present), OR
    // - Ledger holds `codex.starter_id` for it even if the marker content was damaged (Round-3 Item 2(b):
    //   a damaged marker logs and disables seeding, but never turns a working Codex into `None`).
    // Note: symlink/reparse check on `candidate` already ran above, so a swapped symlink is still refused.
    if allow_starter {
        let expected = codex_starter::expected_own_dir(home_dir);
        if expected.canonicalize().ok().as_deref() == Some(canon.as_path()) {
            match expected_starter_id.map(str::trim).filter(|s| !s.is_empty()) {
                Some(id) => {
                    if !codex_starter::is_owned_starter_dir_matching(&expected, id) {
                        eprintln!(
                            "catbot: starter Codex marker at {} is missing or damaged; continuing to use ledger-owned starter without seeding",
                            expected.display()
                        );
                    }
                    return Ok(canon);
                }
                None => {
                    if codex_starter::is_owned_starter_dir(&expected) {
                        return Ok(canon);
                    }
                }
            }
        }
    }

    // Reject filesystem root (`/` or Windows drive root).
    if canon.parent().is_none() {
        return Err("Cannot use the filesystem root as a Codex folder.".into());
    }

    // Reject system directories on Unix.
    #[cfg(unix)]
    {
        const SYSTEM_DIRS: &[&str] = &[
            "/etc", "/var", "/usr", "/proc", "/sys", "/dev", "/boot", "/root", "/bin", "/sbin",
            "/lib", "/lib64",
        ];
        for sys in SYSTEM_DIRS {
            let sp = Path::new(sys);
            if canon == sp || canon.starts_with(sp) {
                return Err(format!("Cannot use system folder {} as a Codex.", canon.display()));
            }
        }
    }

    // Reject Catbot's data dir, its ancestors, and anything inside it (other than verified starter above).
    if let Ok(canon_home) = home_dir.canonicalize() {
        if canon == canon_home || canon.starts_with(&canon_home) || canon_home.starts_with(&canon) {
            return Err("Cannot use Catbot's data folder, its ancestors, or bot workspaces as a Codex.".into());
        }
    } else if canon == home_dir || canon.starts_with(home_dir) || home_dir.starts_with(&canon) {
        return Err("Cannot use Catbot's data folder, its ancestors, or bot workspaces as a Codex.".into());
    }

    // Reject overlap with the memory vault.
    if let Some(mem) = memory_vault {
        let mem_ref = mem.canonicalize().unwrap_or_else(|_| mem.to_path_buf());
        if canon == mem_ref || canon.starts_with(&mem_ref) || mem_ref.starts_with(&canon) {
            return Err("Cannot use the memory vault folder as a Codex.".into());
        }
    }

    // Reject user home itself, its ancestors, and sensitive credential/config dirs under it.
    if let Some(uh) = user_home {
        let canon_uh = uh.canonicalize().unwrap_or_else(|_| uh.to_path_buf());
        if canon == canon_uh || canon_uh.starts_with(&canon) {
            return Err("Cannot use your home folder or its parent as a Codex.".into());
        }
        const SENSITIVE_REL: &[&str] = &[
            ".ssh",
            ".gnupg",
            ".config",
            ".aws",
            ".kube",
            ".docker",
            ".pki",
            ".password-store",
            ".local/share/keyrings",
            ".mozilla",
            ".chrome",
            "AppData/Roaming",
            "AppData/Local/Microsoft",
        ];
        for rel in SENSITIVE_REL {
            let blocked = canon_uh.join(rel);
            let blocked_canon = blocked.canonicalize().unwrap_or(blocked);
            if canon == blocked_canon || canon.starts_with(&blocked_canon) {
                return Err(format!(
                    "Cannot use sensitive configuration or credential folder {} as a Codex.",
                    canon.display()
                ));
            }
        }
    }

    Ok(canon)
}

/// Persists `codex.path`, `codex.source`, and optionally `codex.starter_id`,
/// `codex.managed_link_target`, `codex.link_created_by_catbot`, and `codex.notice_key` in one
/// atomic SQLite transaction (`M1`, `M4`, `S2`).
fn persist_codex_settings_tx(
    ledger: &Mutex<SqlLedger>,
    path: &Path,
    source: CodexSource,
    starter_id: Option<&str>,
    managed_link_target: Option<&Path>,
    link_created_by_catbot: Option<bool>,
    clear_notice: bool,
) -> Result<(), String> {
    let mut guard = ledger.lock().unwrap();
    let tx = guard
        .connection_mut()
        .transaction()
        .map_err(|e| format!("Could not begin Codex settings transaction: {e}"))?;
    let now = chrono::Utc::now().to_rfc3339();
    let path_str = path.to_string_lossy().to_string();
    tx.execute(
        "INSERT INTO ledger_settings (key, value, updated_at) VALUES (?1, ?2, ?3)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
        rusqlite::params![CODEX_PATH_SETTING_KEY, path_str, now],
    )
    .map_err(|e| format!("Could not save Codex path: {e}"))?;
    tx.execute(
        "INSERT INTO ledger_settings (key, value, updated_at) VALUES (?1, ?2, ?3)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
        rusqlite::params![CODEX_SOURCE_SETTING_KEY, source.as_str(), now],
    )
    .map_err(|e| format!("Could not save Codex source: {e}"))?;
    if let Some(sid) = starter_id.map(str::trim).filter(|s| !s.is_empty()) {
        tx.execute(
            "INSERT INTO ledger_settings (key, value, updated_at) VALUES (?1, ?2, ?3)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
            rusqlite::params![CODEX_STARTER_ID_SETTING_KEY, sid, now],
        )
        .map_err(|e| format!("Could not save Codex starter id: {e}"))?;
    }
    if let Some(target) = managed_link_target {
        let target_str = target.to_string_lossy().to_string();
        tx.execute(
            "INSERT INTO ledger_settings (key, value, updated_at) VALUES (?1, ?2, ?3)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
            rusqlite::params![CODEX_MANAGED_LINK_SETTING_KEY, target_str, now],
        )
        .map_err(|e| format!("Could not save managed Codex link target: {e}"))?;
    }
    if let Some(created) = link_created_by_catbot {
        tx.execute(
            "INSERT INTO ledger_settings (key, value, updated_at) VALUES (?1, ?2, ?3)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
            rusqlite::params![CODEX_LINK_CREATED_BY_CATBOT_KEY, if created { "1" } else { "" }, now],
        )
        .map_err(|e| format!("Could not save Codex link provenance: {e}"))?;
    }
    if clear_notice {
        tx.execute(
            "INSERT INTO ledger_settings (key, value, updated_at) VALUES (?1, ?2, ?3)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
            rusqlite::params![CODEX_NOTICE_SETTING_KEY, "", now],
        )
        .map_err(|e| format!("Could not clear Codex notice: {e}"))?;
    }
    tx.commit()
        .map_err(|e| format!("Could not commit Codex settings: {e}"))?;
    Ok(())
}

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
            requires: vec![sql_ledger::CONTRACT.into(), crew_port::JOB_CONTRACT.into()],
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
            provides: vec![app_connectors::PAGES_CONTRACT.into()],
            requires: vec![sql_ledger::CONTRACT.into()],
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

struct EngineUsageBrick;
impl Brick for EngineUsageBrick {
    fn manifest(&self) -> BrickManifest {
        BrickManifest {
            id: "engine-usage".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            required: false,
            provides: vec![engine_usage::CONTRACT.into()],
            requires: vec![sql_ledger::CONTRACT.into()],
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

// Teamwork and automation: assembled in `team_desk.rs`.
struct TeamRunnerBrick;
impl Brick for TeamRunnerBrick {
    fn manifest(&self) -> BrickManifest {
        BrickManifest {
            id: "team-runner".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            required: false,
            provides: vec![team_runner::CONTRACT.into()],
            requires: vec![team_port::ENVELOPE_CONTRACT.into()],
        }
    }
}

struct JobRunsBrick;
impl Brick for JobRunsBrick {
    fn manifest(&self) -> BrickManifest {
        BrickManifest {
            id: "job-runs".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            required: false,
            provides: vec![crew_port::JOB_CONTRACT.into()],
            requires: vec![sql_ledger::CONTRACT.into()],
        }
    }
}

struct SchedulesBrick;
impl Brick for SchedulesBrick {
    fn manifest(&self) -> BrickManifest {
        BrickManifest {
            id: "schedules".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            required: false,
            provides: vec![schedules::JOBS_CONTRACT.into(), schedules::MESSAGES_CONTRACT.into()],
            requires: vec![sql_ledger::CONTRACT.into(), crew_port::JOB_CONTRACT.into()],
        }
    }
}

struct InboxBrick;
impl Brick for InboxBrick {
    fn manifest(&self) -> BrickManifest {
        BrickManifest {
            id: "inbox".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            required: false,
            provides: vec![inbox::CONTRACT.into(), crew_port::NEWS_CONTRACT.into()],
            requires: vec![sql_ledger::CONTRACT.into()],
        }
    }
}

struct TaskBoardBrick;
impl Brick for TaskBoardBrick {
    fn manifest(&self) -> BrickManifest {
        BrickManifest {
            id: "task-board".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            required: false,
            provides: vec![task_board::CONTRACT.into()],
            requires: vec![sql_ledger::CONTRACT.into()],
        }
    }
}

struct BurstBrick;
impl Brick for BurstBrick {
    fn manifest(&self) -> BrickManifest {
        BrickManifest {
            id: "burst".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            required: false,
            provides: vec![burst::CONTRACT.into()],
            requires: vec![sql_ledger::CONTRACT.into()],
        }
    }
}

struct ReviewCheckBrick;
impl Brick for ReviewCheckBrick {
    fn manifest(&self) -> BrickManifest {
        BrickManifest {
            id: "review-check".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            required: false,
            provides: vec![review_check::CONTRACT.into()],
            requires: vec![sql_ledger::CONTRACT.into()],
        }
    }
}

struct ChiefBrick;
impl Brick for ChiefBrick {
    fn manifest(&self) -> BrickManifest {
        BrickManifest {
            id: "chief".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            required: false,
            provides: vec![chief::CONTRACT.into()],
            requires: vec![sql_ledger::CONTRACT.into(), crew_port::JOB_CONTRACT.into()],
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
    /// None when its table couldn't be opened: AIs still answer, and nothing is counted.
    pub engine_usage: Option<Arc<EngineUsageBook>>,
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
    /// When Ollama was last asked for its models.
    models_looked: Mutex<Option<std::time::Instant>>,
    /// A check or a test: it asks an Ollama only at an address it was given.
    in_memory: bool,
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
    pub team: Arc<TeamDesk>,
    pub app_connectors: Arc<SqliteAppConnectors>,
    pub desktop_pets: Arc<desktop_pets::SqliteDesktopPets>,
    pub expansion_hub: Arc<expansion_hub::SqliteExpansionHub>,
    pub command_sandbox: Arc<command_sandbox::SqliteCommandSandbox>,
    pub update_manager: Arc<update_manager::UpdateManager>,
    pub firefox_pane: Arc<firefox_pane::FirefoxPane>,
    pub cloud_drives: Arc<cloud_drives::CloudDrives>,
    pub tools: ToolBricks,
    pub kde_target: Arc<KdeWaylandLiveTarget>,
    pub drive_frame_buffer: Mutex<DriveFrameBuffer>,
    pub http_client: reqwest::Client,
    pub studio_endpoint: Mutex<String>,
    pub studio_key: Mutex<Option<String>>,
    projects_dir: RwLock<PathBuf>,
    pub layout: Mutex<WorkspaceLayout>,
    pub chief_bot_id: Arc<Mutex<Option<String>>>,
    pub codex_state: RwLock<CodexState>,
    /// Pinned identity of the active Codex root (re-verified on every browser/bot read, `M2`/`M3`).
    pinned_codex: RwLock<Option<PinnedCodex>>,
    /// Pinned identity of the memory vault root (`M2`).
    pinned_memory_vault: Option<markdown_browser::PinnedRoot>,
    /// Last Codex target that Catbot itself linked in `<memory_vault>/Codex` (`M4(b)`).
    managed_link_target: RwLock<Option<PathBuf>>,
    /// Explicit provenance flag: true ONLY when Catbot V2 itself created `<memory_vault>/Codex` (Round-3 Item 4).
    link_created_by_catbot: RwLock<bool>,
    /// Serializes Codex switches so settings, bank, link, and bot-access stay consistent (`M4`).
    codex_lock: Mutex<()>,
}

impl AssembledHost {
    /// Boots the complete Catbot V2 foundation on disk (`config.db_path()`) or in memory.
    pub fn boot(
        config: HostConfig,
        in_memory: bool,
        gpus_override: Option<Vec<GpuDevice>>,
    ) -> Result<Arc<Self>, Box<dyn std::error::Error + Send + Sync>> {
        Self::boot_with_codex_starter(
            config,
            in_memory,
            gpus_override,
            Some(Arc::new(StarterCodex)),
        )
    }

    /// Boots Catbot V2 with an injectable `codex-starter` brick (or `None` to run without it).
    pub fn boot_with_codex_starter(
        config: HostConfig,
        in_memory: bool,
        gpus_override: Option<Vec<GpuDevice>>,
        codex_starter: Option<Arc<dyn CodexStarterPort>>,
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

        // Resolve Codex via `codex-starter` before registering banks and preparing the memory vault.
        let memory_vault_candidate = config
            .memory_vault
            .clone()
            .unwrap_or_else(|| config.home_dir.join("memory"));
        let user_home = current_user_home();

        let (saved_codex, saved_starter_id, saved_managed_link, saved_link_created_by_catbot) = {
            let guard = ledger.lock().unwrap();
            let saved_path = guard
                .get_setting(CODEX_PATH_SETTING_KEY)
                .ok()
                .flatten()
                .filter(|s| !s.trim().is_empty());
            let saved_source = guard
                .get_setting(CODEX_SOURCE_SETTING_KEY)
                .ok()
                .flatten()
                .and_then(|s| CodexSource::from_str_opt(&s));
            let starter_id = guard
                .get_setting(CODEX_STARTER_ID_SETTING_KEY)
                .ok()
                .flatten()
                .filter(|s| !s.trim().is_empty());
            let managed_link = guard
                .get_setting(CODEX_MANAGED_LINK_SETTING_KEY)
                .ok()
                .flatten()
                .filter(|s| !s.trim().is_empty())
                .map(PathBuf::from);
            let link_created = guard
                .get_setting(CODEX_LINK_CREATED_BY_CATBOT_KEY)
                .ok()
                .flatten()
                .as_deref()
                == Some("1");
            let saved = saved_path
                .zip(saved_source)
                .map(|(p, source)| SavedCodex {
                    path: PathBuf::from(p),
                    source,
                    starter_id: starter_id.clone(),
                });
            (saved, starter_id, managed_link, link_created)
        };

        let choice = match codex_starter.as_ref() {
            Some(starter) => starter.resolve(&ResolveInputs {
                env_codex: config.codex_env.clone(),
                saved: saved_codex.clone(),
                default_codex_dir: config.codex_vault.clone(),
                home_dir: config.home_dir.clone(),
            }),
            None => CodexChoice {
                path: None,
                source: CodexSource::None,
                missing_saved: None,
            },
        };

        let mut codex_path: Option<PathBuf> = None;
        let mut codex_source = choice.source;
        let mut codex_starter_id: Option<String> = saved_starter_id.clone();
        let mut codex_startup_log: Option<String> = None;
        let mut codex_problem: Option<(String, String, String)> = None;
        // Deferred until after `foundation.boot()?` succeeds (`S2`).
        let mut pending_codex_save: Option<(PathBuf, CodexSource, Option<String>)> = None;

        match choice.source {
            CodexSource::Own => {
                let expected = codex_starter::expected_own_dir(&config.home_dir);
                if let (Some(starter), Some(dir)) = (codex_starter.as_ref(), choice.path.as_ref())
                    && dir == &expected
                {
                    match starter.prepare_with_owner(dir, saved_starter_id.as_deref()) {
                        Ok(rep) => {
                            let effective_id = rep
                                .owner_id
                                .or_else(|| codex_starter::read_owner_marker(dir))
                                .or_else(|| saved_starter_id.clone());
                            codex_starter_id = effective_id.clone();
                            codex_path = Some(dir.clone());
                            if saved_codex.is_none() || saved_starter_id.is_none() || saved_starter_id != effective_id {
                                pending_codex_save = Some((dir.clone(), CodexSource::Own, effective_id));
                            }
                        }
                        Err(err) => {
                            codex_source = CodexSource::None;
                            let msg = format!(
                                "catbot: could not make starter Codex at {}: {err}",
                                dir.display()
                            );
                            eprintln!("{msg}");
                            codex_startup_log = Some(msg);
                            codex_problem = Some((
                                format!("prepare_failed:{}", dir.display()),
                                "Could not create starter Codex".into(),
                                format!(
                                    "Catbot could not create its starter Codex at {}: {err}. Catbot started without a Codex.",
                                    dir.display()
                                ),
                            ));
                        }
                    }
                } else {
                    codex_source = CodexSource::None;
                }
            }
            CodexSource::Found | CodexSource::Saved | CodexSource::Env => {
                if let Some(dir) = choice.path {
                    let expected_own = codex_starter::expected_own_dir(&config.home_dir);
                    let damaged_ledger_starter = choice.source == CodexSource::Saved
                        && saved_codex
                            .as_ref()
                            .is_some_and(|s| s.source == CodexSource::Own)
                        && saved_starter_id.is_some()
                        && dir == expected_own;
                    match validate_codex_root_with_starter(
                        &dir,
                        &config.home_dir,
                        Some(&memory_vault_candidate),
                        user_home.as_deref(),
                        choice.source == CodexSource::Saved,
                        saved_starter_id.as_deref(),
                    ) {
                        Ok(valid) => {
                            codex_path = Some(valid.clone());
                            if damaged_ledger_starter {
                                // Keep ledger-owned starter active as `Own` without seeding (Round-3 Item 2(b)).
                                codex_source = CodexSource::Own;
                            }
                            if choice.source == CodexSource::Found && saved_codex.is_none() {
                                pending_codex_save = Some((valid, CodexSource::Found, None));
                            }
                        }
                        Err(reason) => {
                            codex_source = CodexSource::None;
                            let msg = format!(
                                "catbot: refused unsafe Codex path {}: {reason}",
                                dir.display()
                            );
                            eprintln!("{msg}");
                            codex_startup_log = Some(msg);
                            codex_problem = Some((
                                format!("unsafe:{}", dir.display()),
                                "Codex folder rejected".into(),
                                format!(
                                    "Catbot refused Codex folder {}: {reason}. Catbot started without a Codex.",
                                    dir.display()
                                ),
                            ));
                        }
                    }
                }
            }
            CodexSource::Off => {
                codex_path = None;
            }
            CodexSource::None => {
                codex_path = None;
                if let Some(missing) = choice.missing_saved {
                    let msg = format!(
                        "catbot: saved Codex folder not found at {}",
                        missing.display()
                    );
                    eprintln!("{msg}");
                    codex_startup_log = Some(msg);
                    codex_problem = Some((
                        format!("missing:{}", missing.display()),
                        "Saved Codex folder not found".into(),
                        format!(
                            "Catbot could not find your saved Codex folder at {}. Catbot started without a Codex. Choose another folder in Settings if you moved it.",
                            missing.display()
                        ),
                    ));
                }
            }
        }

        // Register read-only Markdown vaults if configured and present on disk.
        if let Some(ref codex) = codex_path
            && codex.is_dir()
        {
            if let Err(err) = memory_index.register_bank(
                memory_index::CODEX_BANK,
                &BankScope::GlobalReadOnly,
                codex,
            ) {
                eprintln!("catbot: could not register Codex bank at {}: {err}", codex.display());
            }
        } else if let Err(err) = memory_index.unregister_bank(memory_index::CODEX_BANK) {
            eprintln!("catbot: could not clear Codex bank: {err}");
        }
        // The bots' memory vault: the person's, or one in Catbot's own folder.
        let link_existed_before_prepare = memory_vault_candidate
            .join(memory_index::vault::CODEX_LINK)
            .symlink_metadata()
            .is_ok();
        let memory_vault = memory_index::vault::prepare(&memory_vault_candidate, codex_path.as_deref())
            .is_ok()
            .then_some(memory_vault_candidate);
        let mut active_managed_link: Option<PathBuf> = if saved_link_created_by_catbot {
            saved_managed_link.clone()
        } else {
            None
        };
        let mut active_link_created_by_catbot = saved_link_created_by_catbot;
        if let Some(ref mem) = memory_vault {
            // Explicit provenance (Round-3 Item 4): set flag ONLY when Catbot V2 itself creates
            // a brand-new link that did not exist before `vault::prepare`.
            if !link_existed_before_prepare
                && let Some(ref codex) = codex_path
                && mem.join(memory_index::vault::CODEX_LINK).symlink_metadata().is_ok()
            {
                active_managed_link = Some(codex.clone());
                active_link_created_by_catbot = true;
            }
            // Only links with explicit Catbot provenance (and matching target) may be modified or removed.
            let mut known_targets: Vec<PathBuf> = Vec::new();
            if active_link_created_by_catbot
                && let Some(ref m) = active_managed_link
            {
                known_targets.push(m.clone());
            }
            let known_refs: Vec<&Path> = known_targets.iter().map(PathBuf::as_path).collect();
            match codex_path.as_deref().filter(|p| p.is_dir()) {
                Some(codex) => {
                    let current = mem.join(memory_index::vault::CODEX_LINK).canonicalize().ok();
                    let want = codex.canonicalize().ok();
                    if current != want {
                        let existed_now = mem.join(memory_index::vault::CODEX_LINK).symlink_metadata().is_ok();
                        match memory_index::vault::relink_codex_with_owner(mem, Some(codex), Some(&known_refs)) {
                            Ok(true) => {
                                if !existed_now || active_link_created_by_catbot {
                                    active_managed_link = Some(codex.to_path_buf());
                                    active_link_created_by_catbot = true;
                                }
                            }
                            Ok(false) => {}
                            Err(err) => {
                                eprintln!("catbot: could not update memory vault Codex link: {err}");
                            }
                        }
                    }
                }
                None => {
                    // When Codex is off or unavailable, remove ONLY a link Catbot created whose
                    // target still matches (never a pre-existing user symlink, Round-3 Item 4).
                    let existed_now = mem.join(memory_index::vault::CODEX_LINK).symlink_metadata().is_ok();
                    if existed_now {
                        match memory_index::vault::relink_codex_with_owner(mem, None, Some(&known_refs)) {
                            Ok(_) => {
                                active_managed_link = None;
                                active_link_created_by_catbot = false;
                            }
                            Err(err) => {
                                eprintln!("catbot: preserving unmanaged memory vault Codex link: {err}");
                            }
                        }
                    }
                }
            }
            if let Err(err) = memory_index.register_bank(
                memory_index::VAULT_BANK,
                &BankScope::GlobalReadOnly,
                mem,
            ) {
                eprintln!("catbot: could not register memory vault bank at {}: {err}", mem.display());
            }
        }
        let pinned_memory_vault = memory_vault
            .as_deref()
            .and_then(|m| markdown_browser::PinnedRoot::capture(m).ok());
        let initial_pinned_codex = codex_path.as_ref().and_then(|p| {
            markdown_browser::PinnedRoot::capture(p).ok().map(|pinned| PinnedCodex {
                pinned,
                is_own_starter: codex_source == CodexSource::Own,
                starter_id: codex_starter_id.clone(),
                home_dir: config.home_dir.clone(),
                memory_vault: memory_vault.clone(),
                user_home: user_home.clone(),
            })
        });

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
        let desktop_pets = Arc::new(desktop_pets::SqliteDesktopPets::new(Arc::clone(&ledger))?);
        let expansion_hub = Arc::new(expansion_hub::SqliteExpansionHub::new(Arc::clone(&ledger))?);
        let command_sandbox = Arc::new(command_sandbox::SqliteCommandSandbox::new(Arc::clone(&ledger))?);
        let update_manager = Arc::new(update_manager::UpdateManager::new(&config.home_dir));
        let chat_hub = Arc::new(SqliteChatHub::new(Arc::clone(&ledger))?);
        if !in_memory && chat_hub.list_teams().map(|t| t.is_empty()).unwrap_or(false) {
            let v1_db = default_v1_db_path();
            if v1_db.is_file() {
                let _ = chat_hub.import_v1_bots(&v1_db);
            }
        }
        let app_connectors = Arc::new(SqliteAppConnectors::new(
            Arc::clone(&ledger),
            config.home_dir.join("pages"),
        )?);
        let tools = ToolBricks::build(Around {
            ledger: &ledger,
            home_dir: &config.home_dir,
            pages: &app_connectors,
            skills: &skills_runner,
            gpus: &gpu_broker,
            assets: &connector_host,
            events: foundation.registry.event_bus().clone(),
            outside: !in_memory,
        });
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
        let http_client = reqwest::Client::builder()
            .connect_timeout(std::time::Duration::from_secs(5))
            .build()?;
        let studio_endpoint = std::env::var("CATBOT_STUDIO_V2_URL")
            .unwrap_or_else(|_| "http://127.0.0.1:8799".into());
        let studio_key = std::env::var("CATBOT_STUDIO_V2_KEY")
            .ok()
            .filter(|s| !s.is_empty());
        let saved_projects_dir = if !in_memory {
            ledger
                .lock()
                .unwrap()
                .get_setting(PROJECTS_DIR_SETTING_KEY)
                .ok()
                .flatten()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .map(PathBuf::from)
        } else {
            None
        };
        let projects_dir = std::env::var("CATBOT_PROJECTS_DIR")
            .ok()
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .or(saved_projects_dir)
            .unwrap_or_else(|| {
                current_user_home()
                    .unwrap_or_else(|| PathBuf::from("."))
                    .join("Projects")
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
                    SqliteChatHub::read_v1_chief_slug(&default_v1_db_path())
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

        // In memory it is a check or a test: it leaves the person's own AI programs and sign-ins alone.
        let engine_hub = Arc::new(if in_memory {
            EngineHub::with(HubParts::at(Homes::at(&config.home_dir, &config.home_dir)))
        } else {
            EngineHub::new(config.home_dir.clone())
        });
        let engine_usage = EngineUsageBook::new(Arc::clone(&ledger)).ok().map(Arc::new);
        if let Some(book) = &engine_usage {
            engine_hub.set_usage_sink(book.clone());
        }
        let os_bridge = Arc::new(OsBridge::new(Arc::clone(&approval_port)));
        let chief_bot_id = Arc::new(Mutex::new(chief_bot_id));
        if !in_memory {
            let local_prefs = crate::local_prefs::LocalModelPrefs::load(&config.home_dir);
            engine_hub.set_local_patience(local_prefs.to_patience());
        }
        let team = Arc::new(TeamDesk::new(TeamParts {
            ledger: Arc::clone(&ledger),
            bus: foundation.registry.event_bus().clone(),
            agent_team: Arc::clone(&agent_team),
            chat_hub: Arc::clone(&chat_hub),
            engine_hub: Arc::clone(&engine_hub),
            chief_bot_id: Arc::clone(&chief_bot_id),
        }));
        // Tell the user once via Inbox if a user Codex went missing or starter creation failed.
        // Normal starter Codex creation posts no message and no Inbox item (REQ-CXS-016).
        if let Some((notice_key, title, body)) = codex_problem {
            let already = ledger
                .lock()
                .unwrap()
                .get_setting(CODEX_NOTICE_SETTING_KEY)
                .ok()
                .flatten();
            if already.as_deref() != Some(notice_key.as_str()) {
                if let Some(inbox) = team.inbox.as_ref() {
                    inbox.tell(News {
                        kind: NewsKind::NeedsFixing,
                        title,
                        body,
                        bot_id: None,
                        thread_id: None,
                        key: Some(CODEX_PROBLEM_INBOX_KEY.into()),
                    });
                }
                if let Err(err) = ledger
                    .lock()
                    .unwrap()
                    .set_setting(CODEX_NOTICE_SETTING_KEY, &notice_key)
                {
                    eprintln!("catbot: could not persist Codex notice state: {err}");
                }
            }
        } else {
            if let Some(inbox) = team.inbox.as_ref() {
                inbox.settle(CODEX_PROBLEM_INBOX_KEY);
            }
            if let Err(err) = ledger
                .lock()
                .unwrap()
                .set_setting(CODEX_NOTICE_SETTING_KEY, "")
            {
                eprintln!("catbot: could not clear Codex notice state: {err}");
            }
        }
        let home_dir = config.home_dir.clone();

        // Chat: questions, tools and turns.
        let bus = foundation.registry.event_bus().clone();
        let own_door = format!(":{}", config.listen_addr.port());
        let named = own_door.clone();
        // The person sees each email before it goes. And a call to Catbot's own door could answer a
        // question or change a setting. No rule and no earlier yes stands for these.
        let approval_desk = Arc::new(
            ApprovalDesk::new(approval_gate.clone(), Arc::new(DeskLink(bus.clone())))
                .showing_each_time(Box::new(move |a| a.action_kind.starts_with("email.send:") || a.detail.contains(&named))),
        );
        let asks: Arc<dyn ApprovalAskPort> = approval_desk.clone();
        let bot_access = Arc::new(BotAccess {
            hub: chat_hub.clone(),
            projects: project_hub.clone(),
            home: config.home_dir.clone(),
            own_door: own_door.clone(),
            codex: RwLock::new(initial_pinned_codex.clone()),
            vault: memory_vault,
        });
        struct SandboxAdapter(Arc<command_sandbox::SqliteCommandSandbox>);
        impl workspace_tools::CommandSandboxHook for SandboxAdapter {
            fn wrap(
                &self,
                bot_id: &str,
                cwd: &std::path::Path,
                command: &str,
                rw_dirs: &[std::path::PathBuf],
                ro_dirs: &[std::path::PathBuf],
            ) -> Result<Option<workspace_tools::WrappedCommand>, String> {
                self.0
                    .wrap_command(bot_id, cwd, command, rw_dirs, ro_dirs)
                    .map(|opt| {
                        opt.map(|w| workspace_tools::WrappedCommand {
                            program: w.program,
                            args: w.args,
                        })
                    })
                    .map_err(|e| e.to_string())
            }
        }
        let tool_shelf = Arc::new(ToolShelf::new());
        tool_shelf.add(Arc::new(
            workspace_tools::WorkspaceToolProvider::new(bot_access.clone(), asks.clone())
                .with_sandbox(Arc::new(SandboxAdapter(Arc::clone(&command_sandbox)))),
        ));
        {
            let host_assets = connector_host.clone();
            let host_bus = bus.clone();
            let keep_pdf: pdf_craft::KeepPdf = Arc::new(move |filename, bytes| {
                let rec = host_assets
                    .store_asset_bytes(
                        "pdf-craft".into(),
                        asset_bus::AssetKind::Document,
                        filename.into(),
                        "application/pdf".into(),
                        bytes,
                        None,
                    )
                    .map_err(|e| format!("couldn't store PDF asset: {e}"))?;
                host_bus.publish(FoundationEvent {
                    topic: "assets.changed".into(),
                    source_brick: "pdf-craft".into(),
                    payload: serde_json::json!({ "asset_id": rec.asset_id, "filename": rec.filename, "mime_type": "application/pdf" }),
                });
                Ok(rec.asset_id)
            });
            tool_shelf.add(Arc::new(pdf_craft::PdfToolProvider::new(
                bot_access.clone(),
                asks.clone(),
                keep_pdf,
            )));
        }
        let firefox_pane = {
            let ff_bus = bus.clone();
            let notify: firefox_pane::NotifyChange = Arc::new(move |topic, payload| {
                ff_bus.publish(FoundationEvent {
                    topic: topic.into(),
                    source_brick: "firefox-pane".into(),
                    payload,
                });
            });
            Arc::new(firefox_pane::FirefoxPane::new(
                config.home_dir.join("firefox"),
                Some(notify),
            ))
        };
        {
            let ff_assets = connector_host.clone();
            let ff_bus = bus.clone();
            let keep_shot: firefox_pane::KeepScreenshot = Arc::new(move |filename, bytes| {
                let rec = ff_assets
                    .store_asset_bytes(
                        "firefox-pane".into(),
                        asset_bus::AssetKind::Image,
                        filename.into(),
                        "image/png".into(),
                        &bytes,
                        None,
                    )
                    .map_err(|e| format!("couldn't store Firefox screenshot: {e}"))?;
                ff_bus.publish(FoundationEvent {
                    topic: "assets.changed".into(),
                    source_brick: "firefox-pane".into(),
                    payload: serde_json::json!({
                        "asset_id": rec.asset_id,
                        "filename": rec.filename,
                        "mime_type": "image/png"
                    }),
                });
                Ok(rec.asset_id)
            });
            tool_shelf.add(Arc::new(firefox_pane::tools::FirefoxTools::new(
                Arc::clone(&firefox_pane),
                Some(keep_shot),
            )));
        }
        let cloud_drives = {
            let cd_bus = bus.clone();
            let notify: cloud_drives::NotifyChange = Arc::new(move |topic, payload| {
                cd_bus.publish(FoundationEvent {
                    topic: topic.into(),
                    source_brick: "cloud-drives".into(),
                    payload,
                });
            });
            let cd_keys: Arc<dyn keys_port::KeyStorePort> = Arc::new(key_box::FileKeyBox::new(
                config.home_dir.join("secrets").join("connections.json"),
            ));
            Arc::new(cloud_drives::CloudDrives::new(
                Arc::clone(&ledger),
                cd_keys,
                http_client.clone(),
                Some(notify),
            )?)
        };
        {
            let cd_assets = connector_host.clone();
            let cd_bus = bus.clone();
            let keep_asset: cloud_drives::KeepDriveAsset = Arc::new(move |filename, mime, bytes| {
                let kind = if mime.starts_with("image/") {
                    asset_bus::AssetKind::Image
                } else {
                    asset_bus::AssetKind::Document
                };
                let rec = cd_assets
                    .store_asset_bytes(
                        "cloud-drives".into(),
                        kind,
                        filename.into(),
                        mime.into(),
                        &bytes,
                        None,
                    )
                    .map_err(|e| format!("couldn't store cloud drive file: {e}"))?;
                cd_bus.publish(FoundationEvent {
                    topic: "assets.changed".into(),
                    source_brick: "cloud-drives".into(),
                    payload: serde_json::json!({
                        "asset_id": rec.asset_id,
                        "filename": rec.filename,
                        "mime_type": mime
                    }),
                });
                Ok(rec.asset_id)
            });
            tool_shelf.add(Arc::new(cloud_drives::CloudDriveTools::new(
                Arc::clone(&cloud_drives),
                asks.clone(),
                Some(keep_asset),
            )));
        }
        tool_shelf.add(Arc::new(memory_index::MemoryToolProvider::new(memory_index.clone(), bot_access.clone())));
        tool_shelf.add(Arc::new(OsTools { bridge: os_bridge.clone(), asks: asks.clone(), own_door }));
        tool_shelf.add(Arc::new(WorkTools { access: bot_access.clone() }));
        tools.ask.connect(asks.clone());
        for provider in tools.providers().into_iter().chain(team.tool_providers()) {
            tool_shelf.add(provider);
        }
        let tool_door = Arc::new(ToolDoor::new(tool_shelf.clone()).with_pictures(pictures_for_the_door(connector_host.clone(), bot_access.clone())));
        let chat_link = Arc::new(ChatLink {
            bus: bus.clone(),
            access: bot_access.clone(),
            assets: connector_host.clone(),
            desk: approval_desk.clone(),
            door: tool_door.clone(),
            skills: tools.skills.library.clone(),
            team: Arc::downgrade(&team),
            address: std::sync::OnceLock::new(),
        });
        let turn_runner = TurnRunner::new(
            chat_hub.clone(),
            RunnerLinks {
                engine: Arc::new(EngineLink::new(engine_hub.clone(), config.home_dir.clone(), expansion_hub.clone())),
                tools: tool_shelf.clone(),
                tools_on_demand: Arc::new(OnDemand::new(tool_shelf.clone(), &["workspace-tools", "pdf-craft", "firefox-pane", "cloud-drives"])),
                asks: asks.clone(),
                host: chat_link.clone(),
            },
            RunnerSettings::new(config.home_dir.clone()),
        );
        team.watch(&turn_runner);
        if let (Some(chief_ref), Some(usage_book)) = (&team.chief, &engine_usage) {
            let book = Arc::clone(usage_book);
            chief_ref.connect_spend_summary(Arc::new(move || book.brief_spend_line()));
        }
        let (hub, chief) = (chat_hub.clone(), chief_bot_id.clone());
        tools.svg.connect(Arc::new(ClaudeOnce {
            engines: engine_hub.clone(),
            runner: turn_runner.clone(),
            bot: Box::new(move || {
                let chosen = chief.lock().unwrap().clone();
                chosen.or_else(|| hub.list_bots().ok()?.first().map(|b| b.bot_id.clone()))
            }),
        }));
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
        foundation.registry.register(Arc::new(EngineUsageBrick))?;
        foundation.registry.register(Arc::new(OsBridgeBrick))?;
        foundation.registry.register(Arc::new(AutomationHubBrick))?;
        foundation.registry.register(Arc::new(AppConnectorsBrick))?;
        for brick in tools.bricks() {
            foundation.registry.register(brick)?;
        }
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
        foundation.registry.register(Arc::new(TeamRunnerBrick))?;
        foundation.registry.register(Arc::new(JobRunsBrick))?;
        foundation.registry.register(Arc::new(SchedulesBrick))?;
        foundation.registry.register(Arc::new(InboxBrick))?;
        foundation.registry.register(Arc::new(TaskBoardBrick))?;
        foundation.registry.register(Arc::new(BurstBrick))?;
        foundation.registry.register(Arc::new(ReviewCheckBrick))?;
        foundation.registry.register(Arc::new(ChiefBrick))?;
        foundation.registry.register(Arc::new(PlainBrick {
            id: "desktop-pets",
            provides: &[desktop_pets::CONTRACT],
            requires: &[sql_ledger::CONTRACT],
        }))?;
        foundation.registry.register(Arc::new(PlainBrick {
            id: "expansion-hub",
            provides: &[expansion_hub::CONTRACT],
            requires: &[sql_ledger::CONTRACT],
        }))?;
        foundation.registry.register(Arc::new(PlainBrick {
            id: "command-sandbox",
            provides: &[command_sandbox::CONTRACT],
            requires: &[sql_ledger::CONTRACT],
        }))?;
        foundation.registry.register(Arc::new(PlainBrick {
            id: "update-manager",
            provides: &[update_manager::CONTRACT],
            requires: &[],
        }))?;
        foundation.registry.register(Arc::new(PlainBrick {
            id: "firefox-pane",
            provides: &[firefox_pane::CONTRACT],
            requires: &[],
        }))?;
        foundation.registry.register(Arc::new(PlainBrick {
            id: "cloud-drives",
            provides: &[cloud_drives::CONTRACT],
            requires: &[sql_ledger::CONTRACT, keys_port::CONTRACT],
        }))?;
        if codex_starter.is_some() {
            foundation.registry.register(Arc::new(PlainBrick {
                id: "codex-starter",
                provides: &[codex_starter::CONTRACT],
                requires: &[],
            }))?;
        }
        foundation.registry.register(Arc::new(PlainBrick {
            id: "markdown-browser",
            provides: &[markdown_browser::CONTRACT],
            requires: &[],
        }))?;
        foundation.boot()?;

        // Persist the first-start Codex choice only after foundation boot succeeds (`S2`).
        if let Some((ref dir, src, ref sid)) = pending_codex_save {
            if let Err(err) = persist_codex_settings_tx(
                &ledger,
                dir,
                src,
                sid.as_deref(),
                active_managed_link.as_deref(),
                Some(active_link_created_by_catbot),
                true,
            ) {
                eprintln!("catbot: could not persist initial Codex choice at {}: {err}", dir.display());
            }
        } else {
            if active_link_created_by_catbot != saved_link_created_by_catbot
                && let Err(err) = ledger.lock().unwrap().set_setting(
                    CODEX_LINK_CREATED_BY_CATBOT_KEY,
                    if active_link_created_by_catbot { "1" } else { "" },
                )
            {
                eprintln!("catbot: could not persist Codex link provenance: {err}");
            }
            if active_link_created_by_catbot {
                if let Some(ref target) = active_managed_link
                    && saved_managed_link.as_deref() != Some(target.as_path())
                    && let Err(err) = ledger
                        .lock()
                        .unwrap()
                        .set_setting(CODEX_MANAGED_LINK_SETTING_KEY, &target.to_string_lossy())
                {
                    eprintln!("catbot: could not persist managed Codex link target: {err}");
                }
            } else if saved_managed_link.is_some()
                && let Err(err) = ledger
                    .lock()
                    .unwrap()
                    .set_setting(CODEX_MANAGED_LINK_SETTING_KEY, "")
            {
                eprintln!("catbot: could not clear managed Codex link target: {err}");
            }
        }

        let codex_state = RwLock::new(CodexState {
            path: codex_path,
            source: codex_source,
            startup_log: codex_startup_log,
        });

        // Seed Studio ProducerBot (`@studio-producer`) only when Catbot Studio V2 is installed
        // on this machine so fresh Catbot V2 installs bundle only Moxie.
        if !in_memory {
            let studio_installed = expansion_hub.get("studio").is_some()
                || projects_dir
                    .join("Catbot-StudioV2/target/release/studio-engine")
                    .is_file()
                || projects_dir
                    .join("Catbot-StudioV2/target/release/studio-engine.exe")
                    .is_file()
                || projects_dir
                    .join("Catbot-StudioV2/target/debug/studio-engine")
                    .is_file();
            if studio_installed {
                let preferred_engine = chat_hub
                    .get_bot("moxie")
                    .map(|b| b.engine_id)
                    .unwrap_or_else(|_| "ollama".into());
                crate::studio_producer::ensure_studio_producer(
                    &chat_hub,
                    &home_dir,
                    &projects_dir,
                    &preferred_engine,
                );
            }
        }

        Ok(Arc::new(Self {
            foundation: Mutex::new(foundation),
            ledger,
            approval_gate,
            gpu_broker,
            local_infer,
            engine_hub,
            engine_usage,
            os_bridge,
            approval_desk,
            tool_shelf,
            tool_door,
            turn_runner,
            bot_access,
            chat_link,
            bus,
            listen_addr: config.listen_addr,
            models_looked: Mutex::new(None),
            in_memory,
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
            team,
            app_connectors,
            desktop_pets,
            expansion_hub,
            command_sandbox,
            update_manager,
            firefox_pane,
            cloud_drives,
            tools,
            kde_target,
            drive_frame_buffer,
            http_client,
            studio_endpoint: Mutex::new(studio_endpoint),
            studio_key: Mutex::new(studio_key),
            projects_dir: RwLock::new(projects_dir),
            layout: Mutex::new(layout),
            chief_bot_id,
            codex_state,
            pinned_codex: RwLock::new(initial_pinned_codex),
            pinned_memory_vault,
            managed_link_target: RwLock::new(active_managed_link),
            link_created_by_catbot: RwLock::new(active_link_created_by_catbot),
            codex_lock: Mutex::new(()),
        }))
    }

    pub fn projects_dir(&self) -> PathBuf {
        self.projects_dir.read().unwrap().clone()
    }

    pub fn set_projects_dir(&self, raw: PathBuf) -> Result<PathBuf, String> {
        let s = raw.to_string_lossy().trim().to_string();
        if s.is_empty() {
            return Err("Choose a folder path.".into());
        }
        let path = PathBuf::from(&s);
        if !path.is_absolute() {
            return Err("Please enter a full folder path.".into());
        }
        if !path.is_dir() {
            return Err(format!("Folder does not exist: {}", path.display()));
        }
        let canonical = path.canonicalize().unwrap_or(path);
        let clean = canonical
            .to_str()
            .and_then(|p| p.strip_prefix(r"\\?\"))
            .map(PathBuf::from)
            .unwrap_or(canonical);
        {
            let mut guard = self.ledger.lock().unwrap();
            guard
                .set_setting(PROJECTS_DIR_SETTING_KEY, &clean.to_string_lossy())
                .map_err(|e| format!("Could not save Projects folder: {e}"))?;
        }
        *self.projects_dir.write().unwrap() = clean.clone();
        self.publish(
            "project.saved",
            "project-hub",
            serde_json::json!({ "projects_dir": clean }),
        );
        Ok(clean)
    }

    /// Re-verifies the registered Codex root against its pinned identity (canonical path + Unix
    /// device/inode) and `validate_codex_root` (`M2`, `M3`). Returns `Ok(Some(pinned))` when valid,
    /// `Ok(None)` when no Codex is configured, or `Err(reason)` if tampered/replaced.
    pub fn verified_codex_pinned(&self) -> Result<Option<markdown_browser::PinnedRoot>, String> {
        let entry = self.pinned_codex.read().unwrap().clone();
        match entry {
            None => Ok(None),
            Some(c) => {
                c.verify()?;
                Ok(Some(c.pinned))
            }
        }
    }

    /// Re-verifies the pinned root for a browser-supported vault (`codex` or `catbot-memory`) (`M2`, `M3`).
    pub fn verified_vault_pinned(&self, bank: &str) -> Result<Option<markdown_browser::PinnedRoot>, String> {
        match bank {
            memory_index::CODEX_BANK => self.verified_codex_pinned(),
            memory_index::VAULT_BANK => match self.pinned_memory_vault.as_ref() {
                None => Ok(None),
                Some(p) => {
                    p.verify().map_err(|e| format!("Memory vault unavailable: {e}"))?;
                    Ok(Some(p.clone()))
                }
            },
            _ => Ok(None),
        }
    }

    /// Current Codex status. If the registered Codex root fails pinned identity or safety checks
    /// (e.g. replaced by a symlink or another folder), reports Codex unavailable (`M2`, `M3`).
    pub fn codex_status(&self) -> CodexState {
        let st = self.codex_state.read().unwrap().clone();
        if st.path.is_some()
            && let Err(err) = self.verified_codex_pinned()
        {
            eprintln!("catbot: Codex unavailable: {err}");
            return CodexState {
                path: None,
                source: CodexSource::None,
                startup_log: Some(format!("Codex unavailable: {err}")),
            };
        }
        st
    }

    /// Saves a user-chosen Codex folder and switches to it without restart (`REQ-CXS-042`, `M3`, `M4`).
    ///
    /// - Serialized behind `codex_lock` so settings, bank, link, pinned identity, and bot-access stay consistent.
    /// - Validates the candidate folder against unsafe roots (data dir, bot workspaces, home, credentials).
    /// - Preserves `CodexSource::Own` when reselecting Catbot's verified starter folder (`M4(c)`).
    /// - Stages and verifies the memory vault link atomically; refuses to modify an unmanaged user symlink (`M4(a)/(b)`).
    /// - Checks and reports rollback errors if a step fails after linking.
    /// - `WorkspaceToolProvider` reads `BotAccess` per tool call (immediately adopting the new Codex and
    ///   revoking the old one); already-launched account engine processes keep their launch folders until the next turn (`M4(d)`).
    /// - Never moves, deletes, or writes into the old or new folder.
    pub fn set_codex_folder(&self, raw_path: PathBuf) -> Result<CodexState, String> {
        let _guard = self.codex_lock.lock().unwrap();
        let saved_starter_id = self
            .ledger
            .lock()
            .unwrap()
            .get_setting(CODEX_STARTER_ID_SETTING_KEY)
            .ok()
            .flatten()
            .filter(|s| !s.trim().is_empty());
        let user_home = current_user_home();
        let next = validate_codex_root_with_starter(
            &raw_path,
            &self.home_dir,
            self.bot_access.vault.as_deref(),
            user_home.as_deref(),
            true,
            saved_starter_id.as_deref(),
        )?;

        // Preserve `CodexSource::Own` when reselecting Catbot's verified starter folder (`M4(c)`).
        let expected_own = codex_starter::expected_own_dir(&self.home_dir);
        let is_own_starter = expected_own.canonicalize().ok().as_deref() == Some(next.as_path())
            && match saved_starter_id.as_deref() {
                Some(id) => codex_starter::is_owned_starter_dir_matching(&expected_own, id),
                None => codex_starter::is_owned_starter_dir(&expected_own),
            };
        let next_source = if is_own_starter {
            CodexSource::Own
        } else {
            CodexSource::Saved
        };
        let next_starter_id = if is_own_starter {
            codex_starter::read_owner_marker(&expected_own).or(saved_starter_id.clone())
        } else {
            None
        };

        let next_pinned_root = markdown_browser::PinnedRoot::capture(&next)
            .map_err(|e| format!("Could not pin Codex folder {}: {e}", next.display()))?;
        let next_pinned_codex = PinnedCodex {
            pinned: next_pinned_root,
            is_own_starter,
            starter_id: next_starter_id.clone(),
            home_dir: self.home_dir.clone(),
            memory_vault: self.bot_access.vault.clone(),
            user_home,
        };

        let prev_state = self.codex_state.read().unwrap().clone();
        let prev_managed = self.managed_link_target.read().unwrap().clone();
        let prev_link_created = *self.link_created_by_catbot.read().unwrap();
        let prev_bank = self
            .memory_index
            .bank_root(memory_index::CODEX_BANK)
            .ok()
            .flatten();

        // Explicit provenance (Round-3 Item 4): only replace an existing `Codex` link if Catbot V2
        // itself created it AND its current target matches `prev_managed`.
        let mut known_targets: Vec<PathBuf> = Vec::new();
        if prev_link_created
            && let Some(ref m) = prev_managed
        {
            known_targets.push(m.clone());
        }
        let known_refs: Vec<&Path> = known_targets.iter().map(PathBuf::as_path).collect();

        // 1. Atomically stage, verify, and swap the memory vault `Codex` link (`M4(a)`, `M4(b)`).
        let mut relinked_vault = false;
        let mut next_link_created = prev_link_created;
        if let Some(ref vault) = self.bot_access.vault {
            let link_existed_before = vault.join(memory_index::vault::CODEX_LINK).symlink_metadata().is_ok();
            relinked_vault = memory_index::vault::relink_codex_with_owner(
                vault,
                Some(&next),
                Some(&known_refs),
            )?;
            if relinked_vault && (!link_existed_before || prev_link_created) {
                next_link_created = true;
            }
        } else {
            memory_index::map::clear_cache();
        }

        let rollback_link = |vault: &Path| -> Option<String> {
            let mut rollback_known = known_targets.clone();
            rollback_known.push(next.clone());
            let rb_refs: Vec<&Path> = rollback_known.iter().map(PathBuf::as_path).collect();
            let restore_target = if prev_link_created { prev_state.path.as_deref() } else { None };
            memory_index::vault::relink_codex_with_owner(vault, restore_target, Some(&rb_refs))
                .err()
        };

        // 2. Register the new Codex bank (bumps bank generation so any in-flight refresh aborts).
        if let Err(err) = self.memory_index.register_bank(
            memory_index::CODEX_BANK,
            &BankScope::GlobalReadOnly,
            &next,
        ) {
            let mut msg = format!("Could not register Codex vault: {err}");
            if relinked_vault
                && next_link_created
                && let Some(ref vault) = self.bot_access.vault
                && let Some(rb_err) = rollback_link(vault)
            {
                eprintln!("catbot: Codex link rollback failed: {rb_err}");
                msg.push_str(&format!(" (link rollback also failed: {rb_err})"));
            }
            return Err(msg);
        }

        // 3. Persist path, source, and managed link provenance atomically; restore link, bank, and
        //    search index rows on failure (Round-3 Item 5).
        if let Err(err) = persist_codex_settings_tx(
            &self.ledger,
            &next,
            next_source,
            next_starter_id.as_deref(),
            (relinked_vault && next_link_created).then_some(next.as_path()),
            Some(next_link_created),
            true,
        ) {
            let mut rollback_errors: Vec<String> = Vec::new();
            let bank_rb = match prev_bank.as_deref() {
                Some(old) => self
                    .memory_index
                    .register_bank(memory_index::CODEX_BANK, &BankScope::GlobalReadOnly, old)
                    .and_then(|_| self.memory_index.refresh(memory_index::CODEX_BANK, old).map(|_| ())),
                None => self.memory_index.unregister_bank(memory_index::CODEX_BANK),
            };
            if let Err(rb_err) = bank_rb {
                eprintln!("catbot: Codex bank rollback/refresh failed: {rb_err}");
                rollback_errors.push(format!("bank rollback failed: {rb_err}"));
            }
            if relinked_vault
                && next_link_created
                && let Some(ref vault) = self.bot_access.vault
                && let Some(rb_err) = rollback_link(vault)
            {
                eprintln!("catbot: Codex link rollback failed: {rb_err}");
                rollback_errors.push(format!("link rollback failed: {rb_err}"));
            }
            return if rollback_errors.is_empty() {
                Err(err)
            } else {
                Err(format!("{err} ({})", rollback_errors.join("; ")))
            };
        }

        // 4. Commit in-memory state (pinned root + bot_access + status) and refresh the index.
        *self.pinned_codex.write().unwrap() = Some(next_pinned_codex.clone());
        self.bot_access.set_codex(Some(next_pinned_codex));
        if relinked_vault && next_link_created {
            *self.managed_link_target.write().unwrap() = Some(next.clone());
            *self.link_created_by_catbot.write().unwrap() = true;
        }
        let updated = CodexState {
            path: Some(next.clone()),
            source: next_source,
            startup_log: None,
        };
        *self.codex_state.write().unwrap() = updated.clone();

        if let Some(inbox) = self.team.inbox.as_ref() {
            inbox.settle(CODEX_PROBLEM_INBOX_KEY);
        }
        if let Err(err) = self.memory_index.refresh(memory_index::CODEX_BANK, &next) {
            eprintln!("catbot: initial refresh of switched Codex at {} failed: {err}", next.display());
        }

        self.publish(
            "codex.changed",
            "codex-starter",
            serde_json::json!({
                "path": next,
                "source": next_source.as_str(),
                "source_label": next_source.label(),
            }),
        );
        Ok(updated)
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

    /// Once the home door listens: connects chat and the team, goes on with what waited, and
    /// starts the work that comes round again. Call it once, inside the runtime.
    pub fn start(self: &Arc<Self>) {
        let _ = self.chat_link.address.set(format!("http://{}", self.listen_addr));
        let runner = self.turn_runner.clone();
        self.team.connect(Arc::new(TurnRunnerHandle(runner.clone())), self.approval_desk.clone(), Some(Arc::new(HostSteer(runner.clone()))));
        self.team.start_with(|| {
            for ask in self.approval_desk.open() {
                self.publish("ask.opened", "approval-desk", serde_json::json!({ "ask": ask }));
            }
            if let Err(e) = runner.resume() {
                eprintln!("catbot: the waiting messages could not be read ({e})");
            }
        });
        self.watch_mail();
        self.keep_notes_indexed();
    }

    /// Asks Ollama which models it has, so that the list is right when a page shows it: Ollama can
    /// start after Catbot, and models come and go. At most every ten seconds, or every minute on a
    /// computer that doesn't have it. The page waits a moment at most: later news comes as
    /// `models.changed`.
    pub async fn look_for_local_models(&self) {
        use std::time::{Duration, Instant};
        const USUAL: &str = "http://127.0.0.1:11434";
        let known: Vec<String> = self.local_infer.registered_configs().into_iter().map(|c| c.slot.model_name).collect();
        let Ok(ollama) = self.engine_hub.describe_engine("ollama", &known) else { return };
        let at = ollama.base_url.trim_end_matches('/').trim_end_matches("/v1").to_string();
        if self.in_memory && at == USUAL {
            return;
        }
        {
            let mut looked = self.models_looked.lock().unwrap();
            let again = Duration::from_secs(if ollama.installed { 10 } else { 60 });
            if looked.is_some_and(|t| t.elapsed() < again) {
                return;
            }
            *looked = Some(Instant::now());
        }
        let (infer, bus) = (Arc::clone(&self.local_infer), self.bus.clone());
        let look = tokio::spawn(async move {
            // An Ollama that is off is no problem to report here: its row says that it isn't ready.
            let found = infer.discover_ollama_slots(&at).await.unwrap_or_default();
            if found.iter().any(|c| !known.contains(&c.slot.model_name)) {
                bus.publish(FoundationEvent { topic: "models.changed".into(), source_brick: "local-infer".into(), payload: serde_json::json!({}) });
            }
        });
        let _ = tokio::time::timeout(Duration::from_millis(700), look).await;
    }

    fn watch_mail(&self) {
        let Some(watch) = self.mail_watch() else { return };
        let closing = self.closing.clone();
        tokio::spawn(async move {
            while !closing.load(std::sync::atomic::Ordering::SeqCst) {
                watch.look().await;
                tokio::time::sleep(mail_watch::EVERY).await;
            }
        });
    }

    /// None when the mailboxes or the triggers are off.
    pub fn mail_watch(&self) -> Option<MailWatch> {
        Some(MailWatch {
            mail: self.tools.mail.clone()?,
            triggers: self.team.triggers.clone()?,
            news: self.team.inbox.clone().map(|i| i as Arc<dyn crew_port::NewsPort>),
            ledger: self.ledger.clone(),
            failed: Mutex::default(),
        })
    }

    fn keep_notes_indexed(&self) {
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
            team_notes: Vec::new(),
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
        if let Ok(rt) = tokio::runtime::Handle::try_current() {
            let ff = Arc::clone(&self.firefox_pane);
            rt.spawn(async move {
                ff.stop().await;
            });
        }
        self.team.shut_down();
        self.foundation.lock().unwrap().shutdown()
    }
}
