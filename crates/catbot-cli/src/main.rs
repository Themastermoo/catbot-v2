//! Catbot V2 CLI (`catbot doctor`, `catbot bricks`, `catbot serve`).

use std::net::SocketAddr;

use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(name = "catbot", version, about = "Catbot V2 local-first modular bot platform")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Check foundation assembly and brick contracts.
    Doctor,
    /// List registered bricks and their provided/required ports.
    Bricks,
    /// Start the loopback host server (127.0.0.1 only).
    Serve {
        #[arg(long, default_value = "127.0.0.1:8788")]
        listen: SocketAddr,
    },
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let cli = Cli::parse();
    match cli.command {
        Command::Doctor => {
            let mut reg = catbot_server::build_default_registry()?;
            let count = reg.manifests().len();
            reg.stop_all()?;
            println!("Catbot V2 doctor: OK ({count} foundation bricks verified)");
        }
        Command::Bricks => {
            let mut reg = catbot_server::build_default_registry()?;
            for (m, st) in reg.manifests() {
                println!(
                    "{:<18} v{:<12} {:?}  provides={:?} requires={:?}",
                    m.id, m.version, st, m.provides, m.requires
                );
            }
            reg.stop_all()?;
        }
        Command::Serve { listen } => {
            println!("Catbot V2 listening on http://{listen}");
            catbot_server::serve(listen).await?;
        }
    }
    Ok(())
}
