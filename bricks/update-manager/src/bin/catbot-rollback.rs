//! Offline recovery entry point for scripts/go-back.sh. Do not boot the server or run migrations.
use std::io::{self, Write};
use std::path::PathBuf;
use update_manager::UpdateManager;

fn ask(prompt: &str) -> io::Result<String> {
    print!("{prompt} ");
    io::stdout().flush()?;
    let mut reply = String::new();
    io::stdin().read_line(&mut reply)?;
    Ok(reply.trim().to_owned())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args_os().skip(1);
    let home = PathBuf::from(args.next().ok_or("Missing Catbot V2 home")?);
    let binary = PathBuf::from(args.next().ok_or("Missing Catbot V2 binary path")?);
    let manager = UpdateManager::new(&home);
    let snapshots = manager.list_snapshots();
    if snapshots.is_empty() {
        return Err("No rollback snapshots found".into());
    }
    println!("Quit Catbot V2 before restoring. Available snapshots");
    for (index, snap) in snapshots.iter().enumerate() {
        println!("[{}] {} ({})", index + 1, snap.id, snap.version);
    }
    let index = ask("Pick a snapshot number to restore")?.parse::<usize>()?;
    let snap = index
        .checked_sub(1)
        .and_then(|i| snapshots.get(i))
        .ok_or("Invalid selection")?;
    let restore_db = snap.has_db
        && ask("Also restore the database and set today's chats aside? [y/N]")?
            .eq_ignore_ascii_case("y");
    if !snap.has_binary && !restore_db {
        return Err("Nothing selected to restore".into());
    }
    let result = manager.rollback_to(
        &snap.id,
        snap.has_binary.then_some(binary.as_path()),
        restore_db,
        Some(&home.join("catbot_v2.db")),
    )?;
    if let Some(path) = result.preserved_db_path {
        println!("Saved today's database at {path}");
    }
    println!(
        "Restored {}. You can now relaunch Catbot V2.",
        result.snapshot_id
    );
    Ok(())
}
