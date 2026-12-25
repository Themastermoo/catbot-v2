//! Installing AI programs from Catbot, one at a time for each AI, and how far each is.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use engine_kit::AbortOnDrop;
use engine_setup::{Source, download, install, newer, pinned, runnable};
use serde::Serialize;

use crate::catalogue::{StaticEngine, find};
use crate::{EngineError, EngineGroup, EngineHub};

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct InstallState {
    /// `idle`, `installing`, `installed` or `failed`.
    pub state: &'static str,
    /// The last thing the installer said.
    pub line: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub percent: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// The version Catbot downloads, and the one its maker lists now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Latest {
    pub ours: String,
    pub listed: String,
    pub behind: bool,
}

type States = Arc<Mutex<HashMap<String, InstallState>>>;

#[derive(Default)]
pub struct Installs {
    states: States,
    tasks: Mutex<HashMap<String, AbortOnDrop<()>>>,
}

fn set(states: &States, id: &str, change: impl FnOnce(&mut InstallState)) {
    change(states.lock().unwrap_or_else(|e| e.into_inner()).entry(id.into()).or_default());
}

impl EngineHub {
    /// The maker's own line, when Catbot can run it here.
    fn install_line(&self, e: &StaticEngine) -> Option<String> {
        if let Some(line) = self.parts.install_lines.get(e.id) {
            return Some(line.clone());
        }
        if cfg!(windows) && e.id == "claude" {
            return Some("powershell -NoProfile -ExecutionPolicy Bypass -Command \"irm https://claude.ai/install.ps1 | iex\"".into());
        }
        runnable(e.install_hint)
    }

    fn source(&self, e: &StaticEngine) -> Option<Source> {
        self.parts.downloads.get(e.id).cloned().or_else(|| Source::of(pinned(e.id)?))
    }

    pub(crate) fn can_install(&self, e: &StaticEngine) -> bool {
        self.source(e).is_some() || self.install_line(e).is_some()
    }

    pub fn install_state(&self, engine_id: &str) -> Result<InstallState, EngineError> {
        let e = find(engine_id)?;
        let kept = self.installs.states.lock().unwrap_or_else(|e| e.into_inner()).get(e.id).cloned();
        Ok(kept.unwrap_or(InstallState { state: "idle", ..InstallState::default() }))
    }

    /// Starts it, or answers how far the one under way is.
    pub fn start_install(self: &Arc<Self>, engine_id: &str) -> Result<InstallState, EngineError> {
        let e = find(engine_id)?;
        let trouble = |detail: String| EngineError::Unavailable { engine_id: e.id.into(), detail };
        if e.group != EngineGroup::Account || !self.can_install(e) {
            return Err(trouble(format!("Catbot can't install {} here. See {}", e.name, e.key_page)));
        }
        {
            // Looked at and marked under one lock: two presses start one install.
            let mut all = self.installs.states.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(now) = all.get(e.id).filter(|s| s.state == "installing") {
                return Ok(now.clone());
            }
            all.insert(e.id.into(), InstallState { state: "installing", line: "Starting".into(), ..InstallState::default() });
        }
        let (states, hub, id) = (self.installs.states.clone(), Arc::downgrade(self), e.id);
        let ended = move |done: Result<(), String>| {
            let Some(hub) = hub.upgrade() else { return };
            hub.fresh(id);
            let done = match done {
                Ok(()) if hub.program_of(e).is_none() => Err(format!("The installer finished, but Catbot can't find {}. Start Catbot again, or install it by hand: {}", e.name, e.install_hint)),
                Err(why) => Err(format!("{} didn't install: {why}", e.name)),
                done => done,
            };
            set(&hub.installs.states, id, |s| match done {
                Ok(()) => *s = InstallState { state: "installed", percent: Some(100), ..InstallState::default() },
                Err(why) => (s.state, s.error) = ("failed", Some(why)),
            });
        };
        let task = match (self.source(e), pinned(e.id)) {
            (Some(source), Some(pin)) => {
                let homes = self.parts.homes.clone();
                tokio::spawn(async move {
                    let progress = |got: u64, total: Option<u64>| {
                        set(&states, id, |s| {
                            s.line = format!("Downloaded {} MB", got / 1_000_000);
                            s.percent = total.filter(|t| *t > 0).map(|t| (got * 100 / t).min(100) as u8);
                        });
                    };
                    let done = download(&homes, id, pin.version, &source, progress).await;
                    ended(done.map(|_| ()));
                })
            }
            _ => {
                let line = self.install_line(e).unwrap_or_default();
                let progress = move |said: &str| {
                    let said: String = said.trim().chars().filter(|c| !c.is_control()).take(160).collect();
                    if !said.is_empty() {
                        set(&states, id, |s| s.line = said);
                    }
                };
                install(&line, &self.parts.homes, progress, ended).map_err(|why| {
                    set(&self.installs.states, id, |s| (s.state, s.error) = ("failed", Some(why.clone())));
                    trouble(why)
                })?
            }
        };
        self.installs.tasks.lock().unwrap_or_else(|e| e.into_inner()).insert(id.into(), AbortOnDrop(task));
        self.install_state(id)
    }

    /// For the programs Catbot downloads: whether it is behind.
    pub async fn latest(&self, engine_id: &str) -> Result<Latest, EngineError> {
        let e = find(engine_id)?;
        let trouble = |detail: String| EngineError::Unavailable { engine_id: e.id.into(), detail };
        let ours = pinned(e.id).ok_or_else(|| trouble(format!("Catbot doesn't download {}: it keeps itself up to date.", e.name)))?.version.to_string();
        let listed = self.parts.registry.latest(e.id).await.map_err(trouble)?;
        Ok(Latest { behind: newer(&listed, &ours), ours, listed })
    }
}
