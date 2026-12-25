//! The box's image: built once, and its live view copied out.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use crate::program::Program;

/// The number goes up when the Dockerfile changes.
pub(crate) const IMAGE: &str = "catbot-computer:2";
const DOCKERFILE: &str = include_str!("../image/Dockerfile");
const START: &str = include_str!("../image/start.sh");
const GATE: &str = include_str!("../image/gate.py");
/// The live view's files (the number follows noVNC's in the image).
const VIEW: &str = "novnc-1";

#[derive(Default)]
struct State {
    building: bool,
    problem: Option<String>,
}

pub(crate) struct Image {
    dir: PathBuf,
    /// One build at a time; the others wait for it.
    turn: tokio::sync::Mutex<()>,
    state: Mutex<State>,
}

impl Image {
    pub fn new(dir: PathBuf) -> Self {
        Self { dir, turn: Default::default(), state: Default::default() }
    }

    async fn there(&self, p: &Program) -> bool {
        p.run(&["image", "inspect", "--format", "{{.Id}}", IMAGE], Duration::from_secs(20)).await.is_ok_and(|r| r.ok())
    }

    pub async fn ready(&self, p: &Program) -> bool {
        self.dir.join(VIEW).join("vnc.html").is_file() && self.there(p).await
    }

    /// "ready", "building", "failed" or "missing", and why it failed.
    pub async fn state(&self, p: &Program) -> (&'static str, Option<String>) {
        if self.ready(p).await {
            return ("ready", None);
        }
        let s = self.state.lock().unwrap();
        if s.building { ("building", None) } else if s.problem.is_some() { ("failed", s.problem.clone()) } else { ("missing", None) }
    }

    pub async fn ensure(&self, p: &Program) -> Result<(), String> {
        let _turn = self.turn.lock().await;
        if self.ready(p).await {
            return Ok(());
        }
        *self.state.lock().unwrap() = State { building: true, problem: None };
        let made = self.build(p).await;
        *self.state.lock().unwrap() = State { building: false, problem: made.as_ref().err().cloned() };
        made
    }

    async fn build(&self, p: &Program) -> Result<(), String> {
        let failed = |e: std::io::Error| format!("couldn't write the computer's files: {e}");
        if !self.there(p).await {
            let context = self.dir.join("build");
            std::fs::create_dir_all(&context).map_err(failed)?;
            for (name, text) in [("Dockerfile", DOCKERFILE), ("start.sh", START), ("gate.py", GATE)] {
                std::fs::write(context.join(name), text).map_err(failed)?;
            }
            p.must(&["build", "-t", IMAGE, &context.to_string_lossy()], Duration::from_secs(45 * 60)).await.map_err(|e| format!("the computer's image didn't build: {e}"))?;
        }
        // Out of the image, not a running box, which a bot could have changed.
        let copy = "catbot2-computer-view";
        let _ = p.run(&["rm", "-f", copy], Duration::from_secs(30)).await;
        p.must(&["create", "--name", copy, IMAGE], Duration::from_secs(60)).await.map_err(|e| format!("couldn't open the image: {e}"))?;
        std::fs::create_dir_all(&self.dir).map_err(failed)?;
        let fresh = self.dir.join(format!("{VIEW}.new"));
        let _ = std::fs::remove_dir_all(&fresh);
        let copied = p.must(&["cp", &format!("{copy}:/usr/share/novnc"), &fresh.to_string_lossy()], Duration::from_secs(60)).await;
        let _ = p.run(&["rm", "-f", copy], Duration::from_secs(30)).await;
        copied.map_err(|e| format!("couldn't copy the live view out of the image: {e}"))?;
        let view = self.dir.join(VIEW);
        let _ = std::fs::remove_dir_all(&view);
        std::fs::rename(&fresh, &view).map_err(failed)
    }

    /// One of the live view's own files, never one outside its folder.
    pub fn view_file(&self, name: &str) -> Option<PathBuf> {
        let dir = self.dir.join(VIEW).canonicalize().ok()?;
        if name.split('/').any(|part| part.is_empty() || part.starts_with('.')) {
            return None;
        }
        dir.join(Path::new(name)).canonicalize().ok().filter(|p| p.starts_with(&dir) && p.is_file())
    }
}
