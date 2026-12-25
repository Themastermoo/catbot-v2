//! Installing AI programs, and signing them in, without a terminal. It keeps no list of AIs and no
//! state: the caller says what to run and shows how it goes.

mod callback;
mod download;
mod latest;
mod login;
mod openrouter;
mod pinned;

pub use callback::deliver_callback;
pub use download::{Source, download, folder};
pub use latest::{Registry, newer};
pub use login::{Shown, install, sign_in};
pub use openrouter::OpenRouterLogIn;
pub use pinned::{Asset, Download, Pack, pinned};

/// What follows a parenthesis in an install line is a note for people. Only the makers' own kinds
/// of line are run.
pub fn runnable(line: &str) -> Option<String> {
    let command = line.split(" (").next().unwrap_or_default().trim();
    let known = ["npm install -g ", "curl ", "powershell "].iter().any(|start| command.starts_with(start));
    let here = !(cfg!(windows) && (command.ends_with("| bash") || command.ends_with("| sh")));
    (known && here).then(|| command.to_string())
}

/// Opens a sign-in page in the person's browser. Only https pages. `CATBOT_OPEN_WITH` names
/// another program to hand it to.
pub fn open_in_browser(url: &str) {
    if !url.starts_with("https://") {
        return;
    }
    let mut command = match std::env::var_os("CATBOT_OPEN_WITH").filter(|p| !p.is_empty()) {
        Some(program) => std::process::Command::new(program),
        None if cfg!(windows) => {
            let mut c = std::process::Command::new("rundll32");
            c.arg("url.dll,FileProtocolHandler");
            c
        }
        None if cfg!(target_os = "macos") => std::process::Command::new("open"),
        None => std::process::Command::new("xdg-open"),
    };
    use std::process::Stdio;
    if let Ok(mut child) = command.arg(url).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn() {
        // Waited for, so it doesn't stay behind as a dead process.
        std::thread::spawn(move || child.wait());
    }
}
