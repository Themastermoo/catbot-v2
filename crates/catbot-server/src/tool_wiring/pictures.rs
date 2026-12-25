//! Joins those who draw: the AIs with a saved key and ComfyUI, with the Asset Bus.

use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use asset_bus::AssetKind;
use async_trait::async_trait;
use comfy_client::{Comfy, KeepFile};
use connector_host::ConnectorHost;
use chat_hub::TurnRunner;
use engine_hub::{EngineHub, SecretKeyStore};
use picture_maker::{Access, AskOnce, ApiDrawer, Drawer, Drawn, KeepPicture, Pictures, SvgDrawer};

/// Puts a file on the Asset Bus under a brick's name.
pub fn keep(assets: &Arc<ConnectorHost>, brick: &'static str) -> KeepFile {
    let assets = Arc::clone(assets);
    Arc::new(move |name, mime, bytes| {
        let kind = match mime.split('/').next() {
            Some("image") => AssetKind::Image,
            Some("video") => AssetKind::Video,
            Some("audio") => AssetKind::Audio,
            Some("model") => AssetKind::Mesh3d,
            _ => AssetKind::Document,
        };
        assets.store_asset_bytes(brick.into(), kind, name.into(), mime.into(), bytes, None).map(|a| a.asset_id).map_err(|e| format!("couldn't keep the file: {e}"))
    })
}

/// The key the person saved for an AI, or the one in the environment, read when it's needed.
fn access(home_dir: &Path, engine: &'static str, variable: &'static str, url: &'static str) -> Arc<dyn Fn() -> Option<Access> + Send + Sync> {
    let home: PathBuf = home_dir.into();
    Arc::new(move || {
        let key = SecretKeyStore::open(&home).saved(engine).or_else(|| std::env::var(variable).ok().filter(|k| !k.trim().is_empty()))?;
        Some(Access { url: url.into(), key })
    })
}

struct ComfyDrawer(Arc<Comfy>);

#[async_trait]
impl Drawer for ComfyDrawer {
    fn id(&self) -> &str {
        "comfyui"
    }

    fn label(&self, _model: Option<&str>) -> Option<String> {
        self.0.draws_with().map(|w| format!("ComfyUI · {w}"))
    }

    async fn draw(&self, bot_id: &str, _model: Option<&str>, prompt: &str) -> Result<Drawn, String> {
        self.0.draw(bot_id, prompt).await.map(|m| Drawn::Kept(m.asset_id))
    }
}

/// The AI that writes SVG, connected once the host can ask one; until then nobody draws this way.
#[derive(Default)]
pub struct SvgSlot(RwLock<Option<Arc<dyn AskOnce>>>);

impl SvgSlot {
    pub fn connect(&self, ai: Arc<dyn AskOnce>) {
        *self.0.write().unwrap() = Some(ai);
    }
}

#[async_trait]
impl AskOnce for SvgSlot {
    fn name(&self) -> Option<String> {
        self.0.read().unwrap().as_ref()?.name()
    }

    async fn ask(&self, system: &str, prompt: &str) -> Result<String, String> {
        let ai = self.0.read().unwrap().clone().ok_or("no AI is connected for drawing in SVG")?;
        ai.ask(system, prompt).await
    }
}

/// Claude, asked with nothing in its reach. As in V1, only Claude draws in SVG.
pub struct ClaudeOnce {
    pub engines: Arc<EngineHub>,
    pub runner: Arc<TurnRunner>,
    /// Whose words these count as.
    pub bot: Box<dyn Fn() -> Option<String> + Send + Sync>,
}

impl ClaudeOnce {
    /// The account first, then the key.
    fn engine(&self) -> Option<&'static str> {
        ["claude", "anthropic"].into_iter().find(|id| self.engines.describe_engine(id, &[]).is_ok_and(|e| e.ready) && self.engines.answers_bare(id))
    }
}

#[async_trait]
impl AskOnce for ClaudeOnce {
    fn name(&self) -> Option<String> {
        self.engine().map(|_| "Claude".into())
    }

    async fn ask(&self, system: &str, prompt: &str) -> Result<String, String> {
        let engine = self.engine().ok_or("Claude isn't signed in")?;
        let bot = (self.bot)().ok_or("there is no bot to ask for")?;
        self.runner.ask_once(&bot, engine, system, prompt, std::time::Duration::from_secs(300)).await
    }
}

pub fn keeper(assets: &Arc<ConnectorHost>) -> KeepPicture {
    keep(assets, "picture-maker")
}

pub fn add_drawers(pictures: &Pictures, home_dir: &Path, http: &reqwest::Client, comfy: Option<&Arc<Comfy>>, svg: &Arc<SvgSlot>) {
    pictures.add_drawer(Arc::new(ApiDrawer::openai(access(home_dir, "openai", "OPENAI_API_KEY", "https://api.openai.com/v1"), http.clone())));
    pictures.add_drawer(Arc::new(ApiDrawer::xai(access(home_dir, "xai", "XAI_API_KEY", "https://api.x.ai/v1"), http.clone())));
    if let Some(comfy) = comfy {
        pictures.add_drawer(Arc::new(ComfyDrawer(Arc::clone(comfy))));
    }
    pictures.add_drawer(Arc::new(SvgDrawer(svg.clone())));
}
