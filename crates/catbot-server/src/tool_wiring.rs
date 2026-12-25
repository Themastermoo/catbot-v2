//! Joins the bricks that give bots something outside the chat: connected apps, email, pages,
//! skills, pictures, secrets, computers,
//! Blender.
//!
//! Every one is optional. One that can't start is left out, and only its own feature is off.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use app_connectors::{PageTools, SqliteAppConnectors};
use async_trait::async_trait;
use blender_link::{Blender, BlenderTools};
use bot_computers::{Computers, ComputerTools, SecretSource};
use catbot_foundation::{Brick, BrickManifest, EventBus, FoundationEvent};
use comfy_client::{Comfy, ComfyTools};
use composio_client::ComposioApps;
use connector_host::ConnectorHost;
use email_box::EmailBox;
use gpu_lease::GpuLeasePort;
use key_box::FileKeyBox;
use keys_port::KeyStorePort;
use mcp_client::{McpApps, Servers};
use picture_maker::{Picture, PictureTools, Pictures};
use serde_json::{Value, json};
use secret_broker::Broker;
use skills_runner::{SkillLibrary, SkillTools, SqliteSkillsRunner};
use sql_ledger::SqlLedger;
use turn_port::{ApprovalAnswer, ApprovalAsk, ApprovalAskPort, ToolProviderPort};

pub mod pictures;

/// How long the ComfyUI Catbot started may go unused before it stops.
const COMFY_IDLE: Duration = Duration::from_secs(15 * 60);
/// How long a bot's computer may go unused before it stops.
const COMPUTER_IDLE: Duration = Duration::from_secs(30 * 60);

/// What the bricks here are joined to.
pub struct Around<'a> {
    pub ledger: &'a Arc<Mutex<SqlLedger>>,
    pub home_dir: &'a Path,
    pub pages: &'a Arc<SqliteAppConnectors>,
    pub skills: &'a Arc<SqliteSkillsRunner>,
    pub gpus: &'a Arc<dyn GpuLeasePort>,
    pub assets: &'a Arc<ConnectorHost>,
    pub events: EventBus,
    /// Whether to use what is on this computer: ComfyUI in the home folder, Podman, 1Password.
    /// Off for a host in memory, which is a test.
    pub outside: bool,
}

/// Where the bricks' questions go. The brick that shows them to the person is connected once it
/// exists; until then, and if it is ever missing, every answer is no.
#[derive(Default)]
pub struct AskSlot(RwLock<Option<Arc<dyn ApprovalAskPort>>>);

impl AskSlot {
    pub fn connect(&self, desk: Arc<dyn ApprovalAskPort>) {
        *self.0.write().unwrap() = Some(desk);
    }
}

#[async_trait]
impl ApprovalAskPort for AskSlot {
    async fn ask(&self, ask: ApprovalAsk) -> ApprovalAnswer {
        let desk = self.0.read().unwrap().clone();
        match desk {
            Some(desk) => desk.ask(ask).await,
            None => ApprovalAnswer::Deny { reason: Some("Catbot can't ask the person right now".into()) },
        }
    }
}

pub struct ToolBricks {
    pub ask: Arc<AskSlot>,
    pub mcp: Option<Arc<McpApps>>,
    pub composio: Option<Arc<ComposioApps>>,
    pub mail: Option<Arc<EmailBox>>,
    pub skills: Arc<SkillTools>,
    pub comfy: Option<Arc<Comfy>>,
    pub pictures: Option<Arc<Pictures>>,
    pub secrets: Option<Arc<Broker>>,
    pub computers: Option<Arc<Computers>>,
    pub blender: Option<Arc<Blender>>,
    blender_tools: Option<Arc<BlenderTools>>,
    computer_tools: Option<Arc<ComputerTools>>,
    /// Connect an AI here and "drawing in SVG" is offered for pictures.
    pub svg: Arc<pictures::SvgSlot>,
    pages: Arc<PageTools>,
    events: EventBus,
}

/// A program named in a variable (words with spaces between), or None to look for the usual one.
/// A host that may use nothing outside gets no program at all.
fn program(variable: &str, outside: bool) -> Option<Vec<String>> {
    match std::env::var(variable) {
        Ok(words) if !words.trim().is_empty() => Some(words.split_whitespace().map(String::from).collect()),
        _ if outside => None,
        _ => Some(vec![]),
    }
}

/// Hands secrets from the broker to the computers.
struct Handing(Option<Arc<Broker>>);

#[async_trait]
impl SecretSource for Handing {
    fn allowed(&self, bot_id: &str) -> bool {
        self.0.as_ref().is_some_and(|b| b.allowed(bot_id))
    }
    async fn read(&self, bot_id: &str, wanted: &[(String, String)], how: &str) -> Result<Vec<(String, String)>, String> {
        self.0.as_ref().ok_or("secrets are off")?.read(bot_id, wanted, how).await
    }
    fn scrub(&self, text: &str, secrets: &[(String, String)]) -> String {
        secret_broker::scrub(text, secrets)
    }
}

/// Keeps a brick that started; notes one that didn't, and goes on without it.
fn started<T, E: std::fmt::Display>(name: &str, made: Result<T, E>) -> Option<Arc<T>> {
    made.map(Arc::new).map_err(|e| eprintln!("catbot-v2: {name} is off: {e}")).ok()
}

impl ToolBricks {
    pub fn build(around: Around) -> Self {
        let Around { ledger, home_dir, pages, skills, gpus, assets, events, outside } = around;
        let search: Vec<PathBuf> = std::env::var_os("HOME").filter(|_| outside).map(PathBuf::from).into_iter().collect();
        let slot = Arc::new(AskSlot::default());
        let ask: Arc<dyn ApprovalAskPort> = slot.clone();
        let keys: Arc<dyn KeyStorePort> = Arc::new(FileKeyBox::new(home_dir.join("secrets").join("connections.json")));
        let http = reqwest::Client::new();
        let library = Arc::new(SkillLibrary::new(Arc::clone(ledger), home_dir.join("skills"), http.clone()));
        let servers = started("mcp-client", Servers::new(Arc::clone(ledger), Arc::clone(&keys)));
        let comfy = started("comfy-client", Comfy::new(Arc::clone(ledger), Arc::clone(gpus), pictures::keep(assets, "comfy-client"), search, COMFY_IDLE, http.clone()));
        let svg = Arc::new(pictures::SvgSlot::default());
        let bus = events.clone();
        let tell = Arc::new(move |p: &Picture| {
            bus.publish(FoundationEvent { topic: "picture.changed".into(), source_brick: "picture-maker".into(), payload: json!({ "picture": p }) });
        });
        let pictures = started("picture-maker", Pictures::new(Arc::clone(ledger), pictures::keeper(assets), tell));
        if let Some(p) = &pictures {
            pictures::add_drawers(p, home_dir, &http, comfy.as_ref(), &svg);
        }
        let secrets = started("secret-broker", Broker::new(Arc::clone(ledger), Arc::clone(&keys), program("CATBOT_OP", outside)));
        let bus = events.clone();
        let tell = Arc::new(move || {
            bus.publish(FoundationEvent { topic: "computers.changed".into(), source_brick: "bot-computers".into(), payload: json!({}) });
        });
        let computers = started("bot-computers", Computers::new(Arc::clone(ledger), home_dir.join("computer"), program("CATBOT_CONTAINER", outside), COMPUTER_IDLE, tell));
        let computer_tools = computers.clone().map(|c| {
            let keep = pictures::keep(assets, "bot-computers");
            Arc::new(ComputerTools::new(c, Arc::new(Handing(secrets.clone())), Arc::clone(&ask), Arc::new(move |jpeg| keep("screen.jpg", "image/jpeg", jpeg))))
        });
        if let (Some(c), Ok(now)) = (&computers, tokio::runtime::Handle::try_current()) {
            now.spawn(Arc::clone(c).keep_tidy());
        }
        let folders = if outside { blender_link::usual_roots() } else { vec![] };
        let blender = started("blender-link", Blender::new(Arc::clone(ledger), Arc::clone(&keys), folders, home_dir.join("blender")));
        let blender_tools = blender.clone().map(|b| Arc::new(BlenderTools::new(b, Arc::clone(&ask), pictures::keep(assets, "blender-link"))));
        Self {
            blender,
            blender_tools,
            secrets,
            computers,
            computer_tools,
            comfy,
            pictures,
            svg,
            mcp: servers.map(|s| Arc::new(McpApps::new(s, Arc::clone(&ask)))),
            composio: started("composio-client", ComposioApps::new(Arc::clone(ledger), Arc::clone(&keys), Arc::clone(&ask), http.clone(), composio_client::DEFAULT_API)),
            mail: started("email-box", EmailBox::new(Arc::clone(ledger), Arc::clone(&keys), Arc::clone(&ask))),
            skills: Arc::new(SkillTools::new(library, Arc::clone(skills), Arc::clone(&ask), http)),
            pages: Arc::new(PageTools::new(Arc::clone(pages), ask)),
            ask: slot,
            events,
        }
    }

    /// Every provider of bot tools here, for the chat's list.
    pub fn providers(&self) -> Vec<Arc<dyn ToolProviderPort>> {
        let mut all: Vec<Arc<dyn ToolProviderPort>> = vec![self.pages.clone(), self.skills.clone()];
        all.extend(self.mcp.clone().map(|p| p as Arc<dyn ToolProviderPort>));
        all.extend(self.composio.clone().map(|p| p as Arc<dyn ToolProviderPort>));
        all.extend(self.mail.clone().map(|p| p as Arc<dyn ToolProviderPort>));
        all.extend(self.secrets.clone().map(|p| p as Arc<dyn ToolProviderPort>));
        all.extend(self.computer_tools.clone().map(|p| p as Arc<dyn ToolProviderPort>));
        all.extend(self.blender_tools.clone().map(|p| p as Arc<dyn ToolProviderPort>));
        all.extend(self.comfy.clone().map(|c| Arc::new(ComfyTools::new(c, self.ask.clone())) as Arc<dyn ToolProviderPort>));
        all.extend(self.pictures.clone().map(|p| Arc::new(PictureTools::new(p, self.ask.clone())) as Arc<dyn ToolProviderPort>));
        all
    }

    /// Tells open pages that something here changed.
    pub fn changed(&self, topic: &str, brick: &str, payload: Value) {
        self.events.publish(FoundationEvent { topic: topic.into(), source_brick: brick.into(), payload });
    }

    pub fn bricks(&self) -> Vec<Arc<dyn Brick>> {
        let ledger = sql_ledger::CONTRACT;
        let keys = keys_port::CONTRACT;
        let mut all = vec![part("key-box", keys, &[])];
        if let Some(mcp) = self.mcp.clone() {
            // Stopping Catbot stops what it runs.
            all.push(ending(Part::new("mcp-client", mcp_client::CONTRACT, &[ledger, keys]), move || {
                let mcp = Arc::clone(&mcp);
                async move { mcp.close_all().await }
            }));
        }
        if self.composio.is_some() {
            all.push(part("composio-client", composio_client::CONTRACT, &[ledger, keys]));
        }
        if self.mail.is_some() {
            all.push(part("email-box", email_box::CONTRACT, &[ledger, keys]));
        }
        if let Some(comfy) = self.comfy.clone() {
            all.push(ending(Part::new("comfy-client", comfy_client::CONTRACT, &[ledger, gpu_lease::CONTRACT]), move || {
                let comfy = Arc::clone(&comfy);
                async move { comfy.stop().await }
            }));
        }
        if self.pictures.is_some() {
            all.push(part("picture-maker", picture_maker::CONTRACT, &[ledger]));
        }
        if self.secrets.is_some() {
            all.push(part("secret-broker", secret_broker::CONTRACT, &[ledger, keys]));
        }
        if self.computers.is_some() {
            all.push(part("bot-computers", bot_computers::CONTRACT, &[ledger]));
        }
        if self.blender.is_some() {
            all.push(part("blender-link", blender_link::CONTRACT, &[ledger, keys]));
        }
        all
    }
}

/// A brick with something to end when Catbot stops.
fn ending<F: Future<Output = ()> + Send + 'static>(part: Part, end: impl Fn() -> F + Send + Sync + 'static) -> Arc<dyn Brick> {
    let stop = move || {
        if let Ok(now) = tokio::runtime::Handle::try_current() {
            now.spawn(end());
        }
    };
    Arc::new(Part { stop: Some(Box::new(stop)), ..part })
}

struct Part {
    manifest: BrickManifest,
    stop: Option<Box<dyn Fn() + Send + Sync>>,
}

impl Part {
    fn new(id: &str, provides: &str, requires: &[&str]) -> Self {
        let manifest = BrickManifest {
            id: id.into(),
            version: env!("CARGO_PKG_VERSION").into(),
            required: false,
            provides: vec![provides.into()],
            requires: requires.iter().map(|r| r.to_string()).collect(),
        };
        Self { manifest, stop: None }
    }
}

fn part(id: &str, provides: &str, requires: &[&str]) -> Arc<dyn Brick> {
    Arc::new(Part::new(id, provides, requires))
}

impl Brick for Part {
    fn manifest(&self) -> BrickManifest {
        self.manifest.clone()
    }

    fn stop(&self) -> Result<(), String> {
        if let Some(stop) = &self.stop {
            stop();
        }
        Ok(())
    }
}
