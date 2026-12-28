//! Which bot has a computer, and its life: started, stopped, thrown away, or made again for
//! another way to the internet.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::Utc;
use rusqlite::params;
use serde::Deserialize;
use serde_json::{Value, json};
use sql_ledger::{SqlLedger, SqlMigration};

use crate::image::{IMAGE, Image};
use crate::program::{NONE, Program};

/// How long a bot waits for the person to hand its computer back.
const MOST_HELD: Duration = Duration::from_secs(2 * 60 * 60);

pub fn migrations() -> Vec<SqlMigration> {
    vec![SqlMigration {
        block_id: "computers".into(),
        revision: 1,
        description: "create computers_boxes".into(),
        sql: "CREATE TABLE computers_boxes (
                  bot_id TEXT PRIMARY KEY,
                  network TEXT NOT NULL DEFAULT 'open',
                  sites_json TEXT NOT NULL DEFAULT '[]',
                  made_as TEXT NOT NULL DEFAULT '',
                  since TEXT NOT NULL
              );"
        .into(),
    }, SqlMigration {
        block_id: "computers".into(),
        revision: 2,
        description: "add kind and boat_sandbox for Boat cloud computers".into(),
        sql: "ALTER TABLE computers_boxes ADD COLUMN kind TEXT NOT NULL DEFAULT 'container';
              ALTER TABLE computers_boxes ADD COLUMN boat_sandbox TEXT NOT NULL DEFAULT '';"
            .into(),
    }]
}

/// A bot's computer as the person set it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Entry {
    pub bot_id: String,
    /// "container" (local Docker/Podman) or "boat" (Boat cloud computer).
    pub kind: String,
    /// Its sandbox id at Boat, once created.
    pub boat_sandbox: String,
    /// "open", "listed" (only `sites`) or "offline".
    pub network: String,
    pub sites: Vec<String>,
    /// The way its container was made with; a change makes it again, its files kept.
    made_as: String,
    since: String,
}

impl Entry {
    pub(crate) fn is_boat(&self) -> bool {
        self.kind == "boat"
    }

    fn way(&self) -> String {
        if self.network == "listed" { format!("listed:{}", self.sites.join(",")) } else { self.network.clone() }
    }

    fn gated(&self) -> bool {
        !self.is_boat() && self.network != "open"
    }
}

/// What to change; what is left out stays as it is.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct Change {
    /// Gives the bot a computer, or takes it away with everything on it.
    pub on: Option<bool>,
    /// "container" (local) or "boat" (Boat cloud computer).
    pub kind: Option<String>,
    pub network: Option<String>,
    pub sites: Option<Vec<String>>,
}

fn boat_config() -> Option<(String, String)> {
    let key = std::env::var("CATBOT_BOAT_API_KEY").ok().filter(|k| !k.trim().is_empty())?;
    let base = std::env::var("CATBOT_BOAT_API_URL")
        .ok()
        .filter(|u| !u.trim().is_empty())
        .unwrap_or_else(|| "https://api.boat.dev".into());
    Some((base.trim_end_matches('/').to_string(), key))
}

/// What is known of a box while Catbot runs.
#[derive(Clone, Default)]
struct Live {
    /// "setting up", "starting" or "stopping", while that happens.
    busy: Option<&'static str>,
    port: Option<u16>,
    problem: Option<String>,
    used: Option<Instant>,
    viewers: usize,
    /// The person has the computer: the bot waits.
    held: bool,
}

type Tell = Arc<dyn Fn() + Send + Sync>;

pub struct Computers {
    ledger: Arc<Mutex<SqlLedger>>,
    pub(crate) program: Program,
    pub(crate) image: Image,
    dir: PathBuf,
    idle: Duration,
    live: Mutex<HashMap<String, Live>>,
    /// One start, stop or reset at a time for each bot.
    turns: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    handed_back: tokio::sync::Notify,
    tell: Tell,
}

/// Counts somebody watching, until it's dropped.
pub struct Watching(Arc<Computers>, String);
impl Drop for Watching {
    fn drop(&mut self) {
        self.0.with(&self.1, |live| {
            live.viewers = live.viewers.saturating_sub(1);
            live.used = Some(Instant::now());
        });
        (self.0.tell)();
    }
}

/// A bot's container's name. An id with other letters gets a mark of the whole, so that two
/// bots never share a box.
pub(crate) fn container(bot_id: &str) -> String {
    let clean: String = bot_id.to_lowercase().chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').take(40).collect();
    if clean == bot_id {
        return format!("catbot2-computer-{clean}");
    }
    let mark = bot_id.bytes().fold(0u32, |h, b| h.wrapping_mul(31).wrapping_add(u32::from(b)));
    format!("catbot2-computer-{clean}-{mark:08x}")
}

fn network(bot_id: &str) -> String {
    format!("{}-net", container(bot_id))
}

fn gate(bot_id: &str) -> String {
    format!("{}-gate", container(bot_id))
}

/// A site as it's listed: its host alone ("https://GitHub.com/x" is "github.com").
fn site(text: &str) -> Result<String, String> {
    let lower = text.trim().to_lowercase();
    let host = lower.split("://").last().unwrap_or_default().split(['/', '?', '#']).next().unwrap_or_default();
    let host = host.rsplit('@').next().unwrap_or_default().split(':').next().unwrap_or_default().trim_start_matches("*.").trim_matches('.');
    let fine = host.len() <= 253 && host.contains('.') && host.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.');
    if fine { Ok(host.into()) } else { Err(format!("{text:?} isn't a site's address")) }
}

/// The port on this computer that carries the screen, from `port <name> 6080/tcp`.
fn parse_port(text: &str) -> Option<u16> {
    text.lines().find_map(|line| line.trim().rsplit(':').next()?.trim().parse().ok())
}

impl Computers {
    /// `dir`: Catbot's folder for the image and the live view. `program`: a stand-in for the
    /// container program. `tell` is called when something changed.
    pub fn new(ledger: Arc<Mutex<SqlLedger>>, dir: PathBuf, program: Option<Vec<String>>, idle: Duration, tell: Tell) -> Result<Self, sql_ledger::LedgerError> {
        ledger.lock().unwrap().apply_migrations(&migrations())?;
        Ok(Self { ledger, program: Program { given: program }, image: Image::new(dir.clone()), dir, idle, live: Mutex::default(), turns: Mutex::default(), handed_back: Default::default(), tell })
    }

    fn with<T>(&self, bot_id: &str, f: impl FnOnce(&mut Live) -> T) -> T {
        f(self.live.lock().unwrap().entry(bot_id.into()).or_default())
    }

    fn turn(&self, bot_id: &str) -> Arc<tokio::sync::Mutex<()>> {
        Arc::clone(self.turns.lock().unwrap().entry(bot_id.into()).or_default())
    }

    fn entries(&self) -> Vec<Entry> {
        let guard = self.ledger.lock().unwrap();
        let read = || {
            let mut stmt = guard.connection().prepare("SELECT bot_id, kind, boat_sandbox, network, sites_json, made_as, since FROM computers_boxes ORDER BY since")?;
            stmt.query_map([], |r| {
                Ok(Entry {
                    bot_id: r.get(0)?,
                    kind: r.get(1)?,
                    boat_sandbox: r.get(2)?,
                    network: r.get(3)?,
                    sites: serde_json::from_str(&r.get::<_, String>(4)?).unwrap_or_default(),
                    made_as: r.get(5)?,
                    since: r.get(6)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()
        };
        read().unwrap_or_default()
    }

    pub(crate) fn entry(&self, bot_id: &str) -> Option<Entry> {
        self.entries().into_iter().find(|e| e.bot_id == bot_id)
    }

    fn keep(&self, e: &Entry) -> Result<(), String> {
        self.ledger
            .lock()
            .unwrap()
            .connection()
            .execute(
                "INSERT OR REPLACE INTO computers_boxes (bot_id, kind, boat_sandbox, network, sites_json, made_as, since) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![e.bot_id, e.kind, e.boat_sandbox, e.network, serde_json::to_string(&e.sites).unwrap_or_default(), e.made_as, e.since],
            )
            .map(|_| ())
            .map_err(|e| format!("couldn't save the computer: {e}"))
    }

    fn need(&self, bot_id: &str) -> Result<Entry, String> {
        self.entry(bot_id).ok_or_else(|| "this bot has no computer".into())
    }

    /// Whether a container runs: None when there's no such container.
    async fn running(&self, name: &str) -> Option<bool> {
        let ran = self.program.run(&["inspect", "--format", "{{.State.Running}}", name], Duration::from_secs(20)).await.ok()?;
        ran.ok().then(|| ran.text() == "true")
    }

    // ---- The person's side ----

    async fn shown(&self, e: &Entry) -> Value {
        let live = self.with(&e.bot_id, |l| l.clone());
        let state = match live.busy {
            Some(busy) => busy,
            None if e.is_boat() => {
                if !e.boat_sandbox.is_empty() && live.port.is_some() { "on" } else { "off" }
            }
            None if self.running(&container(&e.bot_id)).await == Some(true) => "on",
            None => "off",
        };
        json!({
            "bot_id": e.bot_id, "kind": e.kind, "boat_sandbox": e.boat_sandbox, "since": e.since, "state": state, "problem": live.problem, "watching": live.viewers,
            "held": live.held, "network": e.network, "sites": e.sites,
        })
    }

    pub async fn view(&self) -> Value {
        let (image, problem) = self.image.state(&self.program).await;
        let mut bots = Vec::new();
        for e in self.entries() {
            bots.push(self.shown(&e).await);
        }
        json!({ "program": self.program.name(), "boat_configured": boat_config().is_some(), "image": image, "image_problem": problem, "idle_minutes": self.idle.as_secs() / 60, "computers": bots })
    }

    /// Gives a bot a computer, takes it away, or sets its way to the internet.
    pub async fn change(self: &Arc<Self>, bot_id: &str, c: Change) -> Result<(), String> {
        if bot_id.trim().is_empty() {
            return Err("which bot?".into());
        }
        if c.on == Some(false) {
            self.reset(bot_id).await?;
            self.ledger.lock().unwrap().connection().execute("DELETE FROM computers_boxes WHERE bot_id = ?1", params![bot_id]).map_err(|e| e.to_string())?;
            self.live.lock().unwrap().remove(bot_id);
            (self.tell)();
            return Ok(());
        }
        let want_kind = c.kind.as_deref().unwrap_or("container");
        if !matches!(want_kind, "container" | "boat") {
            return Err("computer kind must be 'container' or 'boat'".into());
        }
        let mut e = match (self.entry(bot_id), c.on) {
            (Some(e), _) => e,
            (None, Some(true)) => {
                if want_kind != "boat" {
                    self.program.name().ok_or(NONE)?;
                }
                Entry {
                    bot_id: bot_id.into(),
                    kind: want_kind.into(),
                    boat_sandbox: String::new(),
                    network: "open".into(),
                    sites: vec![],
                    made_as: String::new(),
                    since: Utc::now().to_rfc3339(),
                }
            }
            (None, _) => return Err("this bot has no computer".into()),
        };
        if let Some(kind) = c.kind {
            e.kind = kind;
        }
        if let Some(network) = c.network {
            if !matches!(network.as_str(), "open" | "listed" | "offline") {
                return Err("a computer's internet is open, listed or offline".into());
            }
            e.network = network;
        }
        if let Some(sites) = c.sites {
            e.sites = sites.iter().filter(|s| !s.trim().is_empty()).map(|s| site(s)).collect::<Result<_, _>>()?;
            e.sites.sort();
            e.sites.dedup();
        }
        self.keep(&e)?;
        // On now, and made another way: made again at once, so that a site taken off the list is
        // out of reach now and not at the next start.
        if !e.made_as.is_empty() && e.made_as != e.way() && self.running(&container(bot_id)).await == Some(true) {
            self.stop(bot_id).await?;
            let (me, bot) = (Arc::clone(self), bot_id.to_string());
            tokio::spawn(async move { me.start(&bot).await });
        }
        (self.tell)();
        Ok(())
    }

    /// Starts a bot's computer, making it first if need be, and waits until its screen answers.
    pub async fn start(self: &Arc<Self>, bot_id: &str) -> Result<(), String> {
        if let Some(e) = self.entry(bot_id)
            && e.is_boat()
        {
            return self.start_boat(bot_id).await;
        }
        self.program.name().ok_or(NONE)?;
        let turn = self.turn(bot_id);
        let _turn = turn.lock().await;
        // Another start may have finished while this one waited.
        if self.with(bot_id, |l| l.port.is_some()) && self.running(&container(bot_id)).await == Some(true) {
            return Ok(());
        }
        let busy = if self.image.ready(&self.program).await { "starting" } else { "setting up" };
        self.with(bot_id, |l| (l.busy, l.problem) = (Some(busy), None));
        (self.tell)();
        let up = self.bring_up(bot_id).await;
        self.with(bot_id, |l| {
            l.busy = None;
            l.port = up.as_ref().ok().copied();
            l.problem = up.as_ref().err().cloned();
            l.used = Some(Instant::now());
        });
        (self.tell)();
        up.map(|_| ())
    }

    async fn bring_up(&self, bot_id: &str) -> Result<u16, String> {
        let mut e = self.need(bot_id)?;
        let (p, name) = (&self.program, container(bot_id));
        self.image.ensure(p).await?;
        let there = self.running(&name).await;
        let moving = self.dir.join("moving").join(&name);
        // Made for another way to the internet: made again, its files kept.
        if there.is_some() && e.made_as != e.way() {
            self.save_home(&name, &moving).await?;
        }
        if e.gated() {
            self.start_gate(&e).await?;
        } else {
            self.drop_gate(bot_id).await;
        }
        match self.running(&name).await {
            Some(true) => {}
            Some(false) => {
                p.must(&["start", &name], Duration::from_secs(60)).await.map_err(|e| format!("it didn't start: {e}"))?;
            }
            None => {
                let (label, net) = (format!("catbot.bot={bot_id}"), network(bot_id));
                let mut args: Vec<&str> = vec!["run", "-d", "--name", &name, "--hostname", "computer", "--label", &label];
                if e.gated() {
                    // On its own network with no way out: the gate carries its screen, and is its
                    // only road to the sites it may reach.
                    args.extend(["--network", &net, "--network-alias", "computer"]);
                    for setting in ["HTTP_PROXY=http://gate:3128", "HTTPS_PROXY=http://gate:3128", "http_proxy=http://gate:3128", "https_proxy=http://gate:3128", "NO_PROXY=localhost,127.0.0.1", "no_proxy=localhost,127.0.0.1"] {
                        args.extend(["-e", setting]);
                    }
                } else {
                    args.extend(["-p", "127.0.0.1::6080"]);
                }
                args.extend(["--shm-size", "512m", "--memory", "4g", "--cpus", "2", "--pids-limit", "512", IMAGE]);
                p.must(&args, Duration::from_secs(120)).await.map_err(|e| format!("it didn't start: {e}"))?;
                e.made_as = e.way();
                self.keep(&e)?;
            }
        }
        // Files kept from the box before it, now or from a start that was cut off.
        if moving.join("home").is_dir() {
            self.restore_home(&name, &moving).await?;
        }
        let shown_by = if e.gated() { gate(bot_id) } else { name };
        let port = parse_port(&p.must(&["port", &shown_by, "6080/tcp"], Duration::from_secs(20)).await?).ok_or("its screen has no port")?;
        // Its screen answers once the desktop is up.
        for _ in 0..100 {
            if tokio::net::TcpStream::connect(("127.0.0.1", port)).await.is_ok() {
                return Ok(port);
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        Err("it started, but its screen didn't answer".into())
    }

    /// Starts the gate afresh: it keeps nothing, and its list may have changed.
    async fn start_gate(&self, e: &Entry) -> Result<(), String> {
        let (p, net, name) = (&self.program, network(&e.bot_id), gate(&e.bot_id));
        if !p.run(&["network", "inspect", &net], Duration::from_secs(20)).await.is_ok_and(|r| r.ok()) {
            p.must(&["network", "create", "--internal", &net], Duration::from_secs(30)).await.map_err(|e| format!("its network couldn't be made: {e}"))?;
        }
        let _ = p.run(&["rm", "-f", &name], Duration::from_secs(30)).await;
        let sites = format!("CATBOT_SITES={}", if e.network == "listed" { e.sites.join(",") } else { String::new() });
        let label = format!("catbot.bot={}", e.bot_id);
        let args = [
            "run", "-d", "--name", &name, "--label", &label, "-p", "127.0.0.1::6080", "-e", &sites, "-e", "CATBOT_SCREEN=computer:6080",
            "--memory", "256m", "--pids-limit", "128", IMAGE, "python3", "/usr/local/bin/catbot-gate",
        ];
        p.must(&args, Duration::from_secs(60)).await.map_err(|e| format!("its gate didn't start: {e}"))?;
        p.must(&["network", "connect", "--alias", "gate", &net, &name], Duration::from_secs(30)).await.map_err(|e| format!("its gate couldn't join its network: {e}"))?;
        Ok(())
    }

    async fn drop_gate(&self, bot_id: &str) {
        if self.running(&gate(bot_id)).await.is_some() {
            let _ = self.program.run(&["rm", "-f", &gate(bot_id)], Duration::from_secs(30)).await;
        }
        if self.program.run(&["network", "inspect", &network(bot_id)], Duration::from_secs(20)).await.is_ok_and(|r| r.ok()) {
            let _ = self.program.run(&["network", "rm", &network(bot_id)], Duration::from_secs(30)).await;
        }
    }

    /// Copies a box's home folder out and removes the box. If the copy fails, the box stays.
    async fn save_home(&self, name: &str, to: &Path) -> Result<(), String> {
        let _ = std::fs::remove_dir_all(to);
        std::fs::create_dir_all(to).map_err(|e| format!("couldn't make {}: {e}", to.display()))?;
        let _ = self.program.run(&["stop", "-t", "5", name], Duration::from_secs(60)).await;
        // Under another name until it's whole, so that half a copy is never put back.
        let (part, whole) = (to.join("part"), to.join("home"));
        self.program.must(&["cp", &format!("{name}:/home/bot"), &part.to_string_lossy()], Duration::from_secs(30 * 60)).await.map_err(|e| format!("its files couldn't be kept: {e}"))?;
        std::fs::rename(&part, &whole).map_err(|e| format!("its files couldn't be kept: {e}"))?;
        self.program.must(&["rm", "-f", name], Duration::from_secs(60)).await.map(|_| ()).map_err(|e| format!("it couldn't be made again: {e}"))
    }

    async fn restore_home(&self, name: &str, from: &Path) -> Result<(), String> {
        let files = format!("{}/.", from.join("home").to_string_lossy());
        self.program.must(&["cp", &files, &format!("{name}:/home/bot")], Duration::from_secs(30 * 60)).await.map_err(|e| format!("its files couldn't be put back: {e}"))?;
        let _ = self.program.run(&["exec", "-u", "root", name, "chown", "-R", "bot:bot", "/home/bot"], Duration::from_secs(10 * 60)).await;
        let _ = std::fs::remove_dir_all(from);
        Ok(())
    }

    async fn start_boat(&self, bot_id: &str) -> Result<(), String> {
        let Some((base, key)) = boat_config() else {
            return Err("Boat cloud computers need CATBOT_BOAT_API_KEY configured in your environment.".into());
        };
        let mut e = self.need(bot_id)?;
        self.with(bot_id, |l| (l.busy, l.problem) = (Some("starting"), None));
        (self.tell)();
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(30))
            .build()
            .map_err(|err| err.to_string())?;
        let url = if e.boat_sandbox.is_empty() {
            format!("{base}/v1/sandboxes")
        } else {
            format!("{base}/v1/sandboxes/{}/start", e.boat_sandbox)
        };
        let resp = client
            .post(&url)
            .bearer_auth(&key)
            .json(&json!({ "name": container(bot_id) }))
            .send()
            .await
            .map_err(|err| format!("Boat request failed: {err}"));
        let outcome = match resp {
            Ok(r) if r.status().is_success() => {
                let body: Value = r.json().await.unwrap_or_default();
                if let Some(sid) = body["id"].as_str().or_else(|| body["sandbox_id"].as_str()) {
                    e.boat_sandbox = sid.to_string();
                    let _ = self.keep(&e);
                }
                Ok(())
            }
            Ok(r) => Err(format!("Boat returned HTTP {}", r.status())),
            Err(err) => Err(err),
        };
        self.with(bot_id, |l| {
            l.busy = None;
            l.port = outcome.is_ok().then_some(1);
            l.problem = outcome.as_ref().err().cloned();
            l.used = Some(Instant::now());
        });
        (self.tell)();
        outcome
    }

    pub async fn stop(&self, bot_id: &str) -> Result<(), String> {
        if let Some(e) = self.entry(bot_id)
            && e.is_boat()
        {
            if let Some((base, key)) = boat_config()
                && !e.boat_sandbox.is_empty()
                && let Ok(c) = reqwest::Client::builder().timeout(Duration::from_secs(20)).build()
            {
                let _ = c.post(format!("{base}/v1/sandboxes/{}/stop", e.boat_sandbox)).bearer_auth(key).send().await;
            }
            self.with(bot_id, |l| (l.busy, l.port, l.problem) = (None, None, None));
            (self.tell)();
            return Ok(());
        }
        let turn = self.turn(bot_id);
        let _turn = turn.lock().await;
        self.with(bot_id, |l| l.busy = Some("stopping"));
        (self.tell)();
        if self.running(&gate(bot_id)).await == Some(true) {
            let _ = self.program.run(&["stop", "-t", "2", &gate(bot_id)], Duration::from_secs(30)).await;
        }
        let name = container(bot_id);
        let stopped = match self.running(&name).await {
            Some(true) => self.program.must(&["stop", "-t", "5", &name], Duration::from_secs(60)).await.map(|_| ()),
            _ => Ok(()),
        };
        self.with(bot_id, |l| {
            l.busy = None;
            l.port = None;
            l.problem = stopped.as_ref().err().cloned();
        });
        (self.tell)();
        stopped
    }

    /// Throws a bot's computer away, files and all; the next start makes a fresh one.
    pub async fn reset(&self, bot_id: &str) -> Result<(), String> {
        let e = self.need(bot_id)?;
        if e.is_boat() {
            if let Some((base, key)) = boat_config()
                && !e.boat_sandbox.is_empty()
                && let Ok(c) = reqwest::Client::builder().timeout(Duration::from_secs(20)).build()
            {
                let _ = c.delete(format!("{base}/v1/sandboxes/{}", e.boat_sandbox)).bearer_auth(key).send().await;
            }
            let mut next = e;
            next.boat_sandbox.clear();
            let _ = self.keep(&next);
            self.with(bot_id, |l| (l.busy, l.port, l.problem) = (None, None, None));
            (self.tell)();
            return Ok(());
        }
        let turn = self.turn(bot_id);
        let _turn = turn.lock().await;
        self.with(bot_id, |l| (l.busy, l.port) = (Some("stopping"), None));
        (self.tell)();
        self.drop_gate(bot_id).await;
        let name = container(bot_id);
        let gone = match self.running(&name).await {
            Some(_) => self.program.must(&["rm", "-f", &name], Duration::from_secs(60)).await.map(|_| ()),
            None => Ok(()),
        };
        let _ = std::fs::remove_dir_all(self.dir.join("moving").join(&name));
        self.with(bot_id, |l| (l.busy, l.problem) = (None, gone.as_ref().err().cloned()));
        (self.tell)();
        gone
    }

    /// The person takes the computer (the bot waits), or hands it back.
    pub fn hold(&self, bot_id: &str, held: bool) -> Result<(), String> {
        self.need(bot_id)?;
        self.with(bot_id, |l| (l.held, l.used) = (held, Some(Instant::now())));
        self.handed_back.notify_waiters();
        (self.tell)();
        Ok(())
    }

    /// Waits while the person has the computer. False when it wasn't handed back in time.
    pub(crate) async fn wait_while_held(&self, bot_id: &str) -> bool {
        let work = async {
            loop {
                // Listening before looking, so a hand-back in between isn't missed.
                let back = self.handed_back.notified();
                tokio::pin!(back);
                back.as_mut().enable();
                if !self.with(bot_id, |l| l.held) {
                    return;
                }
                back.await;
            }
        };
        tokio::time::timeout(MOST_HELD, work).await.is_ok()
    }

    // ---- Watching ----

    /// The port on 127.0.0.1 where the bot's screen speaks (a websocket), and a mark that it's
    /// being watched, to keep while the view is open.
    pub async fn screen_port(self: &Arc<Self>, bot_id: &str) -> Result<(u16, Watching), String> {
        let e = self.need(bot_id)?;
        let shown_by = if e.gated() { gate(bot_id) } else { container(bot_id) };
        if self.running(&container(bot_id)).await != Some(true) {
            return Err("the computer is off".into());
        }
        let port = parse_port(&self.program.must(&["port", &shown_by, "6080/tcp"], Duration::from_secs(20)).await?).ok_or("its screen has no port")?;
        self.with(bot_id, |l| (l.port, l.viewers) = (Some(port), l.viewers + 1));
        (self.tell)();
        Ok((port, Watching(Arc::clone(self), bot_id.into())))
    }

    /// One of the live view's own files.
    pub fn view_file(&self, name: &str) -> Option<PathBuf> {
        self.image.view_file(name)
    }

    pub(crate) fn used(&self, bot_id: &str) {
        self.with(bot_id, |l| l.used = Some(Instant::now()));
    }

    /// Stops computers that nobody used or watched for a while. Runs as long as Catbot does.
    pub async fn keep_tidy(self: Arc<Self>) {
        let mut tick = tokio::time::interval((self.idle / 4).clamp(Duration::from_millis(100), Duration::from_secs(60)));
        loop {
            tick.tick().await;
            if self.program.name().is_none() {
                continue;
            }
            for e in self.entries() {
                let live = self.with(&e.bot_id, |l| l.clone());
                if live.busy.is_some() || live.viewers > 0 || live.held || self.running(&container(&e.bot_id)).await != Some(true) {
                    continue;
                }
                match live.used {
                    // On from before Catbot started: its time starts now.
                    None => self.used(&e.bot_id),
                    Some(at) if at.elapsed() > self.idle => {
                        let _ = self.stop(&e.bot_id).await;
                    }
                    Some(_) => {}
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sites_ports_and_names_read() {
        assert_eq!(site("https://GitHub.com/x?y").unwrap(), "github.com");
        assert_eq!(site("*.example.org:443").unwrap(), "example.org");
        assert!(site("localhost").is_err() && site("a b.com").is_err() && site("").is_err());
        assert_eq!(parse_port("0.0.0.0:49153\n[::]:49153"), Some(49153));
        assert_eq!(container("ada"), "catbot2-computer-ada");
        assert_ne!(container("a.b"), container("ab"));
        assert!(container("--rm x").starts_with("catbot2-computer-"));
    }
}
