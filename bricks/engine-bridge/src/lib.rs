//! The MCP helper between an account program and the turn that runs it. See README.md.

mod broker;
mod door;
mod serve;
mod tools;

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};

pub use broker::{Broker, PROMPT_TOOL, SERVER_NAME};
pub use tools::{TOOL_WAIT, ToolsServer, tools_server};

/// The word that starts this program as the helper.
const WORD: &str = "engine-bridge-mcp";
/// What stands for "no approvals" where the socket's path goes.
const NO_SOCKET: &str = "-";

static HOSTED: AtomicBool = AtomicBool::new(false);

/// Call this first in `main`. True: this process was the helper and is done, so return. False:
/// go on as usual; from now on turns may start this program as their helper.
pub fn run_if_asked() -> bool {
    let mut args = std::env::args_os().skip(1);
    if args.next().is_none_or(|word| word != WORD) {
        HOSTED.store(true, Ordering::Relaxed);
        return false;
    }
    let socket = args.next().map(PathBuf::from).unwrap_or_else(|| NO_SOCKET.into());
    // On a thread of its own, because `main` may be running a runtime already.
    let served = std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build()?;
        let done = rt.block_on(serve::serve(&socket));
        // Its input is read on a thread that may still be waiting.
        rt.shutdown_background();
        done
    });
    let served = served.join();
    if !matches!(served, Ok(Ok(()))) {
        eprintln!("catbot's helper stopped early");
    }
    true
}

/// The program that runs the helper.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Helper(PathBuf);

impl Helper {
    /// This very program, when its `main` can be the helper ([`run_if_asked`]). Starting any other
    /// would start a second Catbot.
    pub fn here() -> Option<Helper> {
        HOSTED.load(Ordering::Relaxed).then(|| std::env::current_exe().ok()).flatten().map(Helper)
    }

    pub fn at(program: impl Into<PathBuf>) -> Helper {
        Helper(program.into())
    }

    fn command(&self, socket: &str) -> (String, Vec<String>) {
        (self.0.to_string_lossy().into_owned(), vec![WORD.into(), socket.into()])
    }
}
