//! Catbot V2 CLI (`catbot doctor`, `catbot bricks`, `catbot gpus`, `catbot project`, `catbot serve`).

use std::net::SocketAddr;
use std::path::PathBuf;

use catbot_foundation::HostConfig;
use catbot_server::AssembledHost;
use clap::{Parser, Subcommand};
use project_port::{DocStandardProfile, OwnerRef, ProjectWorkspacePort};
use uuid::Uuid;

#[derive(Parser)]
#[command(name = "catbot", version, about = "Catbot V2 local-first modular bot platform")]
struct Cli {
    /// Override runtime data directory (defaults to $CATBOT_V2_HOME, ~/.local/share/catbot-v2 on
    /// Linux, ~/Library/Application Support/catbot-v2 on macOS, or %LOCALAPPDATA%\CatbotV2 on Windows).
    #[arg(long, global = true)]
    home: Option<PathBuf>,

    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Verify foundation boot, SQLite WAL migrations, bricks, and GPU discovery.
    Doctor,
    /// List registered foundation bricks and their provided/required ports.
    Bricks,
    /// List discovered local GPUs and allocatable VRAM headroom.
    Gpus,
    /// Manage native Catbot V2 projects.
    Project {
        #[command(subcommand)]
        action: ProjectAction,
    },
    /// Probe local desktop capture, input, and virtual-desktop readiness (Local Skydive).
    DriveProbe,
    /// Auto-discover local Ollama models into Catbot V2's inference registry (no model cloning).
    DiscoverModels {
        #[arg(long, default_value = "http://127.0.0.1:11434")]
        endpoint: String,
    },
    /// Safely import non-archived bots (and optionally chat history & attachments) from Catbot V1 read-only.
    ImportV1 {
        #[arg(long)]
        v1_db: Option<PathBuf>,
        /// Also import V1 conversations, messages, and valid attachments idempotently.
        #[arg(long, default_value_t = false)]
        with_history: bool,
        /// Optional cap on messages imported per conversation (latest N messages).
        #[arg(long)]
        max_messages: Option<usize>,
    },
    /// Generate a 10-minute single-use pairing code for the Remote Door (phone / work PC).
    PairCode,
    /// List paired Remote Door devices.
    Devices,
    /// Start the loopback host server (127.0.0.1 only) and optional Remote Door listener.
    Serve {
        #[arg(long, default_value = catbot_foundation::DEFAULT_LISTEN)]
        listen: SocketAddr,
        /// Optional paired-device Remote Door listener (e.g. 127.0.0.1:8789 behind Tailscale Funnel).
        #[arg(long)]
        remote_listen: Option<SocketAddr>,
    },
}

#[derive(Subcommand)]
enum ProjectAction {
    /// Save and open a filesystem directory as a native Catbot V2 project.
    Save {
        name: String,
        path: PathBuf,
    },
    /// List saved projects and assigned owners.
    List,
    /// Assign a bot or team to a project.
    Assign {
        project_id: Uuid,
        #[arg(long)]
        bot: Option<String>,
        #[arg(long)]
        team: Option<String>,
    },
    /// Unassign a bot or team from a project.
    Unassign {
        project_id: Uuid,
        #[arg(long)]
        bot: Option<String>,
        #[arg(long)]
        team: Option<String>,
    },
}

fn load_config(home: Option<PathBuf>) -> Result<HostConfig, Box<dyn std::error::Error + Send + Sync>> {
    let cfg = match home {
        Some(dir) => HostConfig::load_or_default(dir)?,
        None => {
            let def = HostConfig::default();
            HostConfig::load_or_default(def.home_dir)?
        }
    };
    Ok(cfg)
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    if catbot_server::assembly::run_helper_if_asked() {
        return Ok(());
    }
    let cli = Cli::parse();
    let cfg = load_config(cli.home)?;

    match cli.command {
        Command::Doctor => {
            let host = AssembledHost::boot(cfg, true, None)?;
            let bricks = host.foundation.lock().unwrap().registry.manifests().len();
            let revs = host.ledger.lock().unwrap().applied_revisions()?.len();
            let gpus = host.gpu_broker.devices().len();
            host.shutdown()?;
            println!(
                "Catbot V2 doctor: OK ({bricks} bricks running, {revs} SQL blocks migrated, {gpus} GPU(s) detected)"
            );
        }
        Command::Bricks => {
            let host = AssembledHost::boot(cfg, true, None)?;
            for (m, st) in host.foundation.lock().unwrap().registry.manifests() {
                println!(
                    "{:<18} v{:<12} {:?}  provides={:?} requires={:?}",
                    m.id, m.version, st, m.provides, m.requires
                );
            }
            host.shutdown()?;
        }
        Command::Gpus => {
            let host = AssembledHost::boot(cfg, true, None)?;
            let devs = host.gpu_broker.devices();
            if devs.is_empty() {
                println!("No AMD or NVIDIA GPUs detected.");
            } else {
                for d in devs {
                    println!(
                        "{:<10} {:?}  {:<28} total={} MiB  allocatable={} MiB",
                        d.id,
                        d.vendor,
                        d.name,
                        d.total_vram_mb,
                        d.allocatable_vram_mb()
                    );
                }
            }
            host.shutdown()?;
        }
        Command::Project { action } => {
            let host = AssembledHost::boot(cfg, false, None)?;
            match action {
                ProjectAction::Save { name, path } => {
                    let abs = if path.is_absolute() {
                        path
                    } else {
                        std::env::current_dir()?.join(path)
                    };
                    let rec = host
                        .project_hub
                        .save_project(name, abs, DocStandardProfile::default())?;
                    println!("Saved project '{}' ({}) at {}", rec.name, rec.project_id, rec.root_path.display());
                }
                ProjectAction::List => {
                    for p in host.project_hub.list_projects()? {
                        println!(
                            "{}  {:<24} open={}  owners={:?}  path={}",
                            p.project_id,
                            p.name,
                            p.is_open,
                            p.owners,
                            p.root_path.display()
                        );
                    }
                }
                ProjectAction::Assign {
                    project_id,
                    bot,
                    team,
                } => {
                    if let Some(b) = bot {
                        let rec = host
                            .project_hub
                            .set_owner(project_id, OwnerRef::Bot(b), true)?;
                        println!("Assigned bot. Owners: {:?}", rec.owners);
                    }
                    if let Some(t) = team {
                        let rec = host
                            .project_hub
                            .set_owner(project_id, OwnerRef::Team(t), true)?;
                        println!("Assigned team. Owners: {:?}", rec.owners);
                    }
                }
                ProjectAction::Unassign {
                    project_id,
                    bot,
                    team,
                } => {
                    if let Some(b) = bot {
                        let rec = host
                            .project_hub
                            .set_owner(project_id, OwnerRef::Bot(b), false)?;
                        println!("Unassigned bot. Owners: {:?}", rec.owners);
                    }
                    if let Some(t) = team {
                        let rec = host
                            .project_hub
                            .set_owner(project_id, OwnerRef::Team(t), false)?;
                        println!("Unassigned team. Owners: {:?}", rec.owners);
                    }
                }
            }
            host.shutdown()?;
        }
        Command::DriveProbe => {
            let p = computer_drive::probe_desktop_environment();
            println!(
                "os={} session={} desktop={} pipewire={} ydotool={} xdotool={} podman={} docker={}",
                p.os,
                p.session_type,
                p.desktop,
                p.has_pipewire,
                p.has_ydotool,
                p.has_xdotool,
                p.has_podman,
                p.has_docker
            );
        }
        Command::DiscoverModels { endpoint } => {
            let host = AssembledHost::boot(cfg, false, None)?;
            let found = host.local_infer.discover_ollama_slots(&endpoint).await?;
            println!("Discovered {} local model slot(s) from {endpoint}:", found.len());
            for s in found {
                println!(
                    "  {:<36} {:?}  vram={} MiB  gpu={:?}  vision={}",
                    s.slot.id, s.slot.tier, s.slot.vram_mb, s.preferred_gpu_id, s.slot.supports_vision
                );
            }
            host.shutdown()?;
        }
        Command::ImportV1 {
            v1_db,
            with_history,
            max_messages,
        } => {
            let host = AssembledHost::boot(cfg, false, None)?;
            let home = std::env::var("HOME").unwrap_or_else(|_| ".".into());
            let default_dir = PathBuf::from(home).join(".local/share/catbot");
            let path = v1_db.unwrap_or_else(|| default_dir.join("catbot.db"));
            if with_history {
                let data_dir = path.parent().map(std::path::Path::to_path_buf).unwrap_or(default_dir);
                let summary = host.chat_hub.import_v1_history(
                    &path,
                    &data_dir,
                    max_messages,
                    |info, bytes| {
                        let kind = if info.mime.starts_with("image/") {
                            asset_bus::AssetKind::Image
                        } else if info.mime.starts_with("audio/") {
                            asset_bus::AssetKind::Audio
                        } else if info.mime.starts_with("video/") {
                            asset_bus::AssetKind::Video
                        } else {
                            asset_bus::AssetKind::Document
                        };
                        let name = std::path::Path::new(&info.name)
                            .file_name()
                            .and_then(|s| s.to_str())
                            .unwrap_or("attachment.bin")
                            .to_string();
                        host.connector_host
                            .store_asset_bytes(
                                format!("v1:{}", info.bot_id),
                                kind,
                                name,
                                info.mime.clone(),
                                bytes,
                                None,
                            )
                            .ok()
                            .map(|r| r.asset_id.to_string())
                    },
                )?;
                println!(
                    "Imported V1 history read-only from {}: bots={} threads={} (skipped={}) messages={} (skipped={}) attachments={}/{}",
                    summary.source_db.display(),
                    summary.bots_imported,
                    summary.threads_imported,
                    summary.threads_skipped_existing,
                    summary.messages_imported,
                    summary.messages_skipped_existing,
                    summary.attachments_imported,
                    summary.attachments_found,
                );
            } else {
                let summary = host.chat_hub.import_v1_bots(&path)?;
                println!(
                    "Imported {} bot(s) read-only from {}: {:?}",
                    summary.bots_imported,
                    summary.source_db.display(),
                    summary.bot_ids
                );
            }
            host.shutdown()?;
        }
        Command::PairCode => {
            let host = AssembledHost::boot(cfg, false, None)?;
            let code = host.remote_door.create_pairing_code()?;
            println!(
                "Remote Door pairing code: {} (expires {}, {} attempts left)",
                code.code,
                code.expires_at.to_rfc3339(),
                code.attempts_left
            );
            host.shutdown()?;
        }
        Command::Devices => {
            let host = AssembledHost::boot(cfg, false, None)?;
            let devs = host.remote_door.list_devices();
            if devs.is_empty() {
                println!("No paired Remote Door devices.");
            } else {
                for d in devs {
                    println!(
                        "{}  {:<24} active={}  paired_at={}",
                        d.device_id,
                        d.name,
                        d.active,
                        d.paired_at.to_rfc3339()
                    );
                }
            }
            host.shutdown()?;
        }
        Command::Serve {
            listen,
            remote_listen,
        } => {
            let mut serve_cfg = cfg;
            serve_cfg.listen_addr = listen;
            println!("Catbot V2 Home Door listening on http://{listen}");
            if let Some(rem) = remote_listen {
                println!("Catbot V2 Remote Door (paired bearer required) listening on http://{rem}");
            }
            catbot_server::serve_with_remote(serve_cfg, remote_listen).await?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serving_uses_the_desktop_port_and_no_remote_listener_by_default() {
        let Command::Serve { listen, remote_listen } =
            Cli::try_parse_from(["catbot", "serve"]).unwrap().command
        else { panic!("expected serve") };
        assert_eq!(listen, HostConfig::default().listen_addr);
        assert_eq!(listen.port(), 8798);
        assert!(remote_listen.is_none());
    }
}
