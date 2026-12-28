//! Local crash reports use an allowlist. Panic payloads can contain arbitrary
//! prompts, credentials or file contents, including formats we cannot recognize.
use std::io::Write;
use std::path::Path;

use chrono::Utc;
use serde_json::{Value, json};
use uuid::Uuid;

fn report(file: &str, line: u32, column: u32) -> Value {
    let file = file.rsplit(['/', '\\']).next().unwrap_or("unknown");
    json!({
        "id": format!("crash-{}", Uuid::new_v4()),
        "version": env!("CARGO_PKG_VERSION"),
        "os": std::env::consts::OS,
        "arch": std::env::consts::ARCH,
        "occurred_at": Utc::now().to_rfc3339(),
        "location": format!("{file}:{line}:{column}"),
        "message": "The app panicked. Private diagnostic text was omitted.",
    })
}

pub fn install_crash_hook(home_dir: &Path) {
    let crashes_dir = home_dir.join("crashes");
    std::panic::set_hook(Box::new(move |info| {
        let data = match info.location() {
            Some(l) => report(l.file(), l.line(), l.column()),
            None => report("unknown", 0, 0),
        };
        // The default hook would print the original payload to stderr.
        let _ = writeln!(std::io::stderr(), "Catbot panic at {}", data["location"]);
        let _ = std::fs::create_dir_all(&crashes_dir);
        let path = crashes_dir.join(format!("{}.json", data["id"].as_str().unwrap_or("crash")));
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        if let Ok(file) = options.open(path) {
            let _ = serde_json::to_writer_pretty(file, &data);
        }
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reports_keep_source_coordinates_without_local_paths_or_payloads() {
        for file in ["/private/folder/main.rs", r"C:\private\folder\main.rs"] {
            let data = report(file, 13, 25);
            assert_eq!(data["location"], "main.rs:13:25");
            assert!(!data.to_string().contains("private"));
            assert_ne!(data["id"], report(file, 13, 25)["id"]);
        }
    }
}
