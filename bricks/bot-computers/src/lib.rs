//! A computer for each bot (`computers.box/v1`): a small Linux desktop in a container.
//!
//! - `program`: runs Podman or Docker, with argument lists, never a shell line of ours.
//! - `image`: builds the box's image and copies the live view out of it.
//! - `boxes`: which bot has one; starting, stopping, throwing away, the way to the internet.
//! - `plan`: what a bot's call does, checked before anything starts.
//! - `tools`: the bots' side (`bot.tools/v1`).

mod boxes;
mod image;
mod plan;
mod program;
mod tools;

use async_trait::async_trait;

pub use boxes::{Change, Computers, Watching, migrations};
pub use tools::{ComputerTools, KeepScreen};

pub const CONTRACT: &str = "computers.box/v1";

/// Where secrets come from, handed into a command or a file and blanked out of its answer.
#[async_trait]
pub trait SecretSource: Send + Sync {
    fn allowed(&self, bot_id: &str) -> bool;
    /// The values of these (variable, reference) pairs. `how` is "command" or "file".
    async fn read(&self, bot_id: &str, wanted: &[(String, String)], how: &str) -> Result<Vec<(String, String)>, String>;
    fn scrub(&self, text: &str, secrets: &[(String, String)]) -> String;
}

/// For a host without secrets.
pub struct NoSecrets;
#[async_trait]
impl SecretSource for NoSecrets {
    fn allowed(&self, _bot_id: &str) -> bool {
        false
    }
    async fn read(&self, _bot_id: &str, _wanted: &[(String, String)], _how: &str) -> Result<Vec<(String, String)>, String> {
        Err("you can't use secrets".into())
    }
    fn scrub(&self, text: &str, _secrets: &[(String, String)]) -> String {
        text.into()
    }
}
