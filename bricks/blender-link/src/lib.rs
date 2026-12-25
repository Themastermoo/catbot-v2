//! Blender on this computer (`blender.link/v1`), for the bots the person chooses.
//!
//! Catbot's own add-on (`addon/catbot_bridge.py`) listens on 127.0.0.1 in Blender and answers
//! only requests with the key Catbot wrote beside it: a line of JSON in, a line out. Looking
//! runs at once; changing, running Python, rendering and saving ask, showing all of it.

mod addon;
mod link;
mod tools;

pub use addon::usual_roots;
pub use link::{Blender, Change, migrations};
pub use tools::{BlenderTools, KeepPicture};

pub const CONTRACT: &str = "blender.link/v1";
