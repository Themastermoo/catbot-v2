//! ComfyUI on this computer (`comfy.run/v1`), for the bots the person chooses.
//!
//! - `api`: talking to ComfyUI: its nodes and models, saved workflows, the queue, its files.
//! - `own`: finds the ComfyUI folders, starts one when it's needed and stops it when idle.
//! - `settings`: the address, the folder, the bots, and the workflow for pictures.
//! - `runs`: one job from start to its files, holding a graphics card lease meanwhile.
//! - `tools`: the bots' side (`bot.tools/v1`). Looking runs at once; running and stopping ask.

mod api;
mod own;
mod runs;
mod settings;
mod tools;

pub use runs::{Comfy, KeepFile, MadeFile};
pub use settings::{Change, Settings, migrations};
pub use tools::ComfyTools;

pub const CONTRACT: &str = "comfy.run/v1";
