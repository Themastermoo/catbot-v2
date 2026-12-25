//! Pictures (`pictures.draw/v1`): who draws, drawing one, and the bots' tool for it.

mod api;
mod pictures;
mod svg;
mod tools;

use async_trait::async_trait;
use uuid::Uuid;

pub use api::{Access, ApiDrawer};
pub use pictures::{Change, KeepPicture, Picture, Pictures, Settings, migrations};
pub use svg::{AskOnce, SvgDrawer};
pub use tools::PictureTools;

pub const CONTRACT: &str = "pictures.draw/v1";

/// What a drawer gives back: the picture itself, or one it already put on the Asset Bus.
pub enum Drawn {
    Bytes { mime: String, bytes: Vec<u8> },
    Kept(Uuid),
}

/// Somebody who can draw.
#[async_trait]
pub trait Drawer: Send + Sync {
    fn id(&self) -> &str;
    /// Its name for the person, given the model chosen for it; None when it can't draw now.
    fn label(&self, model: Option<&str>) -> Option<String>;
    async fn draw(&self, bot_id: &str, model: Option<&str>, prompt: &str) -> Result<Drawn, String>;
}
