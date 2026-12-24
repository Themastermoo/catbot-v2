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
    /// Override runtime data directory (defaults to $CATBOT_V2_HOME or ~/.local/share/catbot-v2).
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
    /// Safely import non-archived bots from Catbot V1 (~/.local/share/catbot/catbot.db) read-only.
    ImportV1 {
        #[arg(long)]
        v1_db: Option<PathBuf>,
    },
    /// Start the loopback host server (127.0.0.1 only).
    Serve {
        #[arg(long, default_value = "127.0.0.1:8788")]
        listen: SocketAddr,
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
        Command::ImportV1 { v1_db } => {
            let host = AssembledHost::boot(cfg, false, None)?;
            let path = v1_db.unwrap_or_else(|| {
                let home = std::env::var("HOME").unwrap_or_else(|_| ".".into());
                PathBuf::from(home).join(".local/share/catbot/catbot.db")
            });
            let summary = host.chat_hub.import_v1_bots(&path)?;
            println!(
                "Imported {} bot(s) read-only from {}: {:?}",
                summary.bots_imported,
                summary.source_db.display(),
                summary.bot_ids
            );
            host.shutdown()?;
        }
        Command::Serve { listen } => {
            let mut serve_cfg = cfg;
            serve_cfg.listen_addr = listen;
            println!("Catbot V2 listening on http://{listen}");
            catbot_server::serve(serve_cfg).await?;
        }
    }
    Ok(())
}
