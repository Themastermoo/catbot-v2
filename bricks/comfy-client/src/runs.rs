//! The brick itself: the person's settings, and one job from its start to its files.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use comfy_graph::convert;
use gpu_lease::{GpuLeaseError, GpuLeasePort, LeaseRequest};
use serde_json::{Map, Value, json};
use sql_ledger::SqlLedger;
use tokio::sync::watch;
use uuid::Uuid;

use crate::api::{self, Api, At};
use crate::own::{Own, is_install};
use crate::settings::{Change, DEFAULT_URL, Settings, Store, migrations};

/// Longest a job is waited for.
const LONGEST_JOB: Duration = Duration::from_secs(60 * 60);
/// Longest a job waits for the graphics card.
const LEASE_TIME: Duration = Duration::from_secs(10 * 60);
/// Inputs that hold a seed, set afresh for each picture.
const SEEDS: [&str; 2] = ["seed", "noise_seed"];
/// Finished jobs remembered, for a bot that asks later.
const MOST_JOBS: usize = 50;

/// Puts a file on the Asset Bus: its name, kind and bytes; its id.
pub type KeepFile = Arc<dyn Fn(&str, &str, &[u8]) -> Result<Uuid, String> + Send + Sync>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MadeFile {
    pub name: String,
    pub mime: String,
    pub asset_id: Uuid,
    /// The copy in the bot's folder, for the bot to use.
    pub path: Option<PathBuf>,
}

/// A picture to put into a workflow before it runs.
pub(crate) struct Upload {
    pub node: String,
    pub input: String,
    pub name: String,
    pub bytes: Vec<u8>,
}

/// How a job stands: None while it goes on.
type State = Option<Result<Vec<MadeFile>, String>>;

pub(crate) struct Job {
    pub bot_id: String,
    pub state: watch::Receiver<State>,
}

pub struct Comfy {
    api: Api,
    own: Arc<Own>,
    store: Store,
    gpus: Arc<dyn GpuLeasePort>,
    keep: KeepFile,
    jobs: Mutex<HashMap<String, Arc<Job>>>,
}

/// Gives the graphics card back however the job ends.
struct Lease(Arc<dyn GpuLeasePort>, Uuid);
impl Drop for Lease {
    fn drop(&mut self) {
        let _ = self.0.release(self.1);
    }
}

impl Comfy {
    /// `roots`: where to look for ComfyUI folders. `idle`: how long one Catbot started may go unused.
    pub fn new(ledger: Arc<Mutex<SqlLedger>>, gpus: Arc<dyn GpuLeasePort>, keep: KeepFile, roots: Vec<PathBuf>, idle: Duration, http: reqwest::Client) -> Result<Self, sql_ledger::LedgerError> {
        ledger.lock().unwrap().apply_migrations(&migrations())?;
        Ok(Self { api: Api::new(http.clone()), own: Arc::new(Own::new(roots, idle, http)), store: Store(ledger), gpus, keep, jobs: Mutex::default() })
    }

    pub fn settings(&self) -> Settings {
        self.store.load()
    }

    /// Whether ComfyUI is there for this bot. "Every bot" is how it starts, so it counts only once
    /// there is a ComfyUI: one that Catbot can start, or an address the person gave.
    pub(crate) fn has(&self, s: &Settings, bot_id: &str) -> bool {
        let there = || s.url != DEFAULT_URL || !self.own.installs(&s.installs).is_empty();
        s.enabled && (s.bot_ids.iter().any(|b| b == bot_id) || (s.all_bots && there()))
    }

    pub(crate) fn at<'a>(&'a self, s: &'a Settings) -> At<'a> {
        At { api: &self.api, url: &s.url }
    }

    /// ComfyUI answering, started by Catbot if it wasn't: before anything is asked of it.
    pub(crate) async fn ready(&self, s: &Settings) -> Result<(), String> {
        if !s.enabled {
            return Err("ComfyUI is switched off in Catbot".into());
        }
        self.own.ensure(&s.url, self.own.chosen(&s.installs, &s.install)).await
    }

    // ---- The person's side ----

    pub async fn change(&self, c: Change) -> Result<Settings, String> {
        let before = self.store.load();
        let mut s = before.clone();
        if let Some(folder) = c.add_install.map(|f| f.trim().trim_end_matches(['/', '\\']).to_string()).filter(|f| !f.is_empty()) {
            if !is_install(folder.as_ref()) {
                return Err(format!("{folder} isn't a ComfyUI folder: it has no main.py and comfy folder in it"));
            }
            if !s.installs.contains(&folder) {
                s.installs.push(folder.clone());
            }
            s.install = folder;
        }
        if let Some(folder) = c.remove_install {
            s.installs.retain(|f| *f != folder);
        }
        if let Some(folder) = c.install {
            if !folder.is_empty() && !self.own.installs(&s.installs).iter().any(|known| known.as_os_str() == folder.as_str()) {
                return Err(format!("{folder} isn't one of the ComfyUI folders Catbot knows"));
            }
            s.install = folder;
        }
        if let Some(url) = c.url {
            let url = url.trim().trim_end_matches('/');
            let url = if url.is_empty() { DEFAULT_URL } else { url };
            if !matches!(reqwest::Url::parse(url), Ok(u) if matches!(u.scheme(), "http" | "https") && u.has_host()) {
                return Err("ComfyUI's address starts http://, like http://127.0.0.1:8188".into());
            }
            s.url = url.into();
        }
        if let Some(w) = c.image_workflow {
            if w != s.image_workflow {
                s.image_prompt.clear();
            }
            s.image_workflow = w;
        }
        s.image_prompt = c.image_prompt.unwrap_or(s.image_prompt);
        s.enabled = c.enabled.unwrap_or(s.enabled);
        // Naming the bots means those, not every bot.
        s.all_bots = c.all_bots.unwrap_or(s.all_bots && c.bot_ids.is_none());
        s.bot_ids = c.bot_ids.unwrap_or(s.bot_ids);
        s.vram_mb = c.vram_mb.unwrap_or(s.vram_mb);
        if let Some(gpu) = c.gpu_id {
            if !gpu.is_empty() && !self.gpus.devices().iter().any(|d| d.id == gpu) {
                return Err("there's no such graphics card".into());
            }
            s.gpu_id = gpu;
        }
        self.store.save(&s)?;
        // Another folder or address, or switched off: Catbot's own stops, and starts when next needed.
        if !s.enabled || s.install != before.install || s.url != before.url {
            self.own.stop().await;
        }
        Ok(s)
    }

    pub async fn start(&self) -> Result<(), String> {
        self.ready(&self.store.load()).await
    }

    /// Stops the ComfyUI Catbot started. One that somebody else started goes on.
    pub async fn stop(&self) {
        self.own.stop().await;
    }

    /// The settings and how ComfyUI is. Looking doesn't start it.
    pub async fn view(&self) -> Value {
        let s = self.store.load();
        let at = self.at(&s);
        let stats = api::get(at, "/system_stats").await;
        let (workflows, prompts, prompt_problem) = match (&stats, s.image_workflow.as_str()) {
            (Err(_), _) => (vec![], vec![], None),
            (Ok(_), "") => (api::workflow_names(at).await.unwrap_or_default(), vec![], None),
            (Ok(_), chosen) => {
                let names = api::workflow_names(at).await.unwrap_or_default();
                match api::runnable(at, chosen).await {
                    Ok(graph) => (names, convert::settable(&graph).into_iter().filter(|v| v["now"].is_string()).collect(), None),
                    Err(why) => (names, vec![], Some(why)),
                }
            }
        };
        let pick = self.own.chosen(&s.installs, &s.install);
        let installs: Vec<Value> = self.own.installs(&s.installs).iter().map(|f| json!({ "folder": f, "chosen": pick.as_ref() == Some(f), "added": s.installs.iter().any(|a| f.as_os_str() == a.as_str()) })).collect();
        json!({
            "settings": s,
            "open": stats.is_ok(),
            "problem": stats.as_ref().err(),
            "version": stats.as_ref().map(|v| v["system"]["comfyui_version"].clone()).unwrap_or_default(),
            "devices": stats.as_ref().ok().and_then(|v| v["devices"].as_array()).map(|d| d.iter().map(|x| x["name"].clone()).collect::<Vec<_>>()).unwrap_or_default(),
            "installs": installs,
            "running_from": self.own.running().await,
            "start_problem": self.own.problem(),
            "workflows": workflows,
            "prompts": prompts,
            "prompt_problem": prompt_problem,
        })
    }

    // ---- One job ----

    /// Room on a graphics card for a run here, waited for if it's busy. None when ComfyUI is on
    /// another computer, or Catbot knows no card.
    async fn lease(&self, s: &Settings) -> Result<Option<Lease>, String> {
        let devices = self.gpus.devices();
        let Some(card) = devices.iter().find(|d| d.id == s.gpu_id).or_else(|| devices.iter().max_by_key(|d| d.allocatable_vram_mb())) else { return Ok(None) };
        if crate::own::local_port(&s.url).is_none() {
            return Ok(None);
        }
        let started = Instant::now();
        loop {
            let ask = LeaseRequest { holder: "comfyui".into(), purpose: "a ComfyUI job".into(), preferred_gpu_id: Some(card.id.clone()), vram_mb: s.vram_mb.min(card.allocatable_vram_mb()), exclusive: false };
            match self.gpus.acquire(ask) {
                Ok(grant) => return Ok(Some(Lease(Arc::clone(&self.gpus), grant.lease_id))),
                Err(GpuLeaseError::InsufficientVram { .. }) if started.elapsed() < LEASE_TIME => tokio::time::sleep(Duration::from_secs(1)).await,
                Err(_) => {
                    let mut busy: Vec<String> = self.gpus.active_leases().into_iter().filter(|l| l.gpu_id == card.id).map(|l| l.holder).collect();
                    busy.dedup();
                    return Err(format!("the graphics card {} has no room: it's used by {}", card.name, busy.join(", ")));
                }
            }
        }
    }

    /// Queues a workflow, with these pictures put in first, copies what it makes into `folder`, and follows it to its end by itself:
    /// a turn that stops doesn't stop the job. The job's id.
    pub(crate) async fn queue(self: &Arc<Self>, bot_id: &str, mut graph: Value, pictures: Vec<Upload>, folder: Option<PathBuf>) -> Result<String, String> {
        let s = self.store.load();
        self.ready(&s).await?;
        let lease = self.lease(&s).await?;
        for p in pictures {
            graph[&p.node]["inputs"][&p.input] = json!(self.at(&s).upload(&p.name, &p.bytes).await?);
        }
        let job = api::queue(self.at(&s), &graph).await?;
        let (tell, state) = watch::channel(None);
        {
            let mut jobs = self.jobs.lock().unwrap();
            if jobs.len() >= MOST_JOBS {
                jobs.retain(|_, j| j.state.borrow().is_none());
            }
            jobs.insert(job.clone(), Arc::new(Job { bot_id: bot_id.into(), state }));
        }
        let (me, id) = (Arc::clone(self), job.clone());
        tokio::spawn(async move {
            let done = me.follow(&s, &id, folder.as_deref()).await;
            // The lease goes back now, so the memory must too, where Catbot runs ComfyUI.
            if me.own.running().await.is_some() {
                let _ = api::post(me.at(&s), "/free", &json!({ "unload_models": true, "free_memory": true })).await;
            }
            drop(lease);
            me.own.used();
            let _ = tell.send(Some(done));
        });
        Ok(job)
    }

    async fn follow(&self, s: &Settings, job: &str, folder: Option<&Path>) -> Result<Vec<MadeFile>, String> {
        let mut kept = Vec::new();
        for m in api::finished(self.at(s), job, LONGEST_JOB).await? {
            let bytes = api::fetch(self.at(s), &m).await?;
            let clean: String = m.filename.chars().map(|c| if c.is_alphanumeric() || "-_. ".contains(c) { c } else { '_' }).collect();
            // Its end is kept, where the kind of file is.
            let clean = clean.trim_start_matches('.').replace("..", "_");
            let name: String = clean.chars().skip(clean.chars().count().saturating_sub(120)).collect();
            let name = if name.is_empty() { "file".to_string() } else { name };
            let mime = api::mime_of(&name);
            let path = folder.and_then(|f| save_in(f, &name, &bytes));
            kept.push(MadeFile { asset_id: (self.keep)(&name, mime, &bytes)?, mime: mime.into(), name, path });
        }
        Ok(kept)
    }

    pub(crate) fn job(&self, id: &str) -> Option<Arc<Job>> {
        self.jobs.lock().unwrap().get(id).cloned()
    }

    /// Waits for a job as long as `limit`. None: it still goes on.
    pub(crate) async fn wait(&self, job: &Job, limit: Duration) -> State {
        let mut state = job.state.clone();
        let done = tokio::time::timeout(limit, state.wait_for(|s| s.is_some())).await;
        match done {
            Ok(Ok(state)) => state.clone(),
            Ok(Err(_)) => Some(Err("Catbot lost sight of the job".into())),
            Err(_) => None,
        }
    }

    pub(crate) async fn cancel(&self, job: &str) -> Result<(), String> {
        let s = self.store.load();
        let at = self.at(&s);
        let queue = api::get(at, "/queue").await?;
        if queue["queue_running"].as_array().into_iter().flatten().any(|q| q[1] == job) {
            api::post(at, "/interrupt", &json!({ "prompt_id": job })).await?;
        } else {
            api::post(at, "/queue", &json!({ "delete": [job] })).await?;
        }
        Ok(())
    }

    // ---- Pictures ----

    /// The workflow that draws pictures, when one is chosen and ComfyUI is on.
    pub fn draws_with(&self) -> Option<String> {
        let s = self.store.load();
        (s.enabled && !s.image_workflow.is_empty()).then_some(s.image_workflow)
    }

    /// Draws a picture with the chosen workflow. The person already said yes to it.
    pub async fn draw(self: &Arc<Self>, bot_id: &str, prompt: &str) -> Result<MadeFile, String> {
        let s = self.store.load();
        let name = self.draws_with().ok_or("no ComfyUI workflow is chosen for pictures: choose one in Settings, ComfyUI")?;
        self.ready(&s).await?;
        let mut graph = api::runnable(self.at(&s), &name).await?;
        let at = prompt_input(&graph, &s.image_prompt).ok_or_else(|| format!("{name} has no prompt to put the description in: choose one in Settings, ComfyUI"))?;
        let mut set = Map::new();
        set.insert(at, json!(prompt));
        // A new seed each time, or the same picture comes back.
        for (id, node) in graph.as_object().into_iter().flatten() {
            for seed in SEEDS.iter().filter(|seed| node["inputs"][**seed].is_number()) {
                set.insert(format!("{id}.{seed}"), json!((Uuid::new_v4().as_u128() as u64) >> 14));
            }
        }
        convert::set_values(&mut graph, &set)?;
        let job = self.queue(bot_id, graph, vec![], None).await?;
        let job = self.job(&job).ok_or("the job is gone")?;
        let made = self.wait(&job, LONGEST_JOB + LEASE_TIME).await.ok_or("it took too long")??;
        made.into_iter().find(|m| m.mime.starts_with("image/")).ok_or_else(|| "the workflow saved no picture".into())
    }
}

/// Saves a copy in the folder's `attachments`, never over another file or outside the folder.
fn save_in(folder: &Path, name: &str, bytes: &[u8]) -> Option<PathBuf> {
    use std::io::Write;
    let home = folder.canonicalize().ok()?;
    std::fs::create_dir_all(home.join("attachments")).ok()?;
    let dir = home.join("attachments").canonicalize().ok().filter(|d| d.starts_with(&home))?;
    let (stem, ext) = name.rsplit_once('.').unwrap_or((name, "bin"));
    for n in 1..1000 {
        let path = dir.join(if n == 1 { format!("{stem}.{ext}") } else { format!("{stem} ({n}).{ext}") });
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(mut file) => return file.write_all(bytes).ok().map(|_| path),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(_) => return None,
        }
    }
    None
}

/// Where a workflow's description goes: the setting, or the first prompt that isn't negative.
fn prompt_input(graph: &Value, chosen: &str) -> Option<String> {
    if !chosen.is_empty() {
        return Some(chosen.into());
    }
    let all = convert::settable(graph);
    let is_text = |s: &&Value| s["set"].as_str().is_some_and(|p| p.ends_with(".text") || p.ends_with(".prompt") || p.ends_with(".positive")) && s["now"].is_string();
    let negative = |s: &&Value| s["node"].as_str().is_some_and(|t| t.to_lowercase().contains("neg"));
    let found = all.iter().filter(is_text).find(|s| !negative(s)).or_else(|| all.iter().find(is_text));
    found.and_then(|s| s["set"].as_str().map(str::to_string))
}
