//! What this computer has of each AI: installed, signed in, ready.

use std::path::PathBuf;

use chrono::{DateTime, Utc};
use engine_setup::pinned;
use serde::{Deserialize, Serialize};

use crate::catalogue::{CATALOG, StaticEngine, find};
use crate::keys::last4;
use crate::{EngineError, EngineGroup, EngineHub, EngineProtocol, ModelChoice};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EngineDescriptor {
    pub id: String,
    pub name: String,
    pub group: EngineGroup,
    pub group_heading: String,
    pub protocol: EngineProtocol,
    pub base_url: String,
    pub key_env: String,
    pub needs_key: bool,
    pub key_page: String,
    pub program: String,
    pub install_hint: String,
    pub sign_in_hint: String,
    pub sign_in_with: Option<String>,
    pub default_model: String,
    pub models: Vec<ModelChoice>,
    pub installed: bool,
    pub ready: bool,
    pub key_last4: Option<String>,
    pub status_note: String,
    /// None when Catbot can't tell: the program keeps its sign-in where Catbot doesn't look.
    pub signed_in: Option<bool>,
    /// Catbot can install it from here.
    pub can_install: bool,
    /// It is at its own limit until then.
    pub limited_until: Option<DateTime<Utc>>,
}

impl EngineHub {
    /// Every AI, by group, the ready ones first.
    pub fn list_engines(&self, local_ollama_models: &[String]) -> Vec<EngineDescriptor> {
        let mut all: Vec<EngineDescriptor> = CATALOG.iter().map(|e| self.describe(e, local_ollama_models)).collect();
        all.sort_by_key(|d| (d.group as u8, !d.ready, !d.installed));
        all
    }

    pub fn describe_engine(&self, engine_id: &str, local_ollama_models: &[String]) -> Result<EngineDescriptor, EngineError> {
        Ok(self.describe(find(engine_id)?, local_ollama_models))
    }

    fn describe(&self, e: &StaticEngine, ollama: &[String]) -> EngineDescriptor {
        let key_last4 = if e.needs_key { self.key_of(e).map(|k| last4(&k)) } else { None };
        let program = self.program_of(e);
        let signed_in = match e.group {
            EngineGroup::Account => self.signed_in(e),
            EngineGroup::Api => Some(key_last4.is_some()),
            EngineGroup::Local => None,
        };
        let (installed, ready, status_note) = match e.group {
            EngineGroup::Api => match &key_last4 {
                Some(tail) => (true, true, format!("API key ready ({tail})")),
                None => (true, false, e.sign_in_hint.to_string()),
            },
            EngineGroup::Local if e.id == "ollama" => match (ollama.len(), &program) {
                (0, Some(_)) => (true, false, "Installed. Start Ollama, or get a model for it.".into()),
                (0, None) => (false, false, "Not installed".into()),
                (n, _) => (true, true, format!("{n} model{} ready", if n == 1 { "" } else { "s" })),
            },
            // It has no program to look for; a turn finds out.
            EngineGroup::Local => (false, false, e.sign_in_hint.into()),
            EngineGroup::Account => match (&program, signed_in) {
                (None, _) => (false, false, "Not installed".into()),
                (Some(_), Some(false)) => (true, false, e.sign_in_hint.into()),
                (Some(at), Some(true)) => (true, true, format!("Signed in ({})", at.display())),
                (Some(_), None) => (true, true, format!("Installed. If it isn't signed in: {}", e.sign_in_hint)),
            },
        };
        let choice = |id: &str, label: &str| ModelChoice { id: id.into(), label: label.into() };
        let models = if e.id == "ollama" && !ollama.is_empty() {
            ollama.iter().map(|m| choice(m, m)).collect()
        } else {
            self.known_models(e).into_iter().map(|m| ModelChoice { id: m.id, label: m.label }).collect()
        };
        EngineDescriptor {
            id: e.id.into(),
            name: e.name.into(),
            group: e.group,
            group_heading: e.group.heading().into(),
            protocol: e.protocol,
            base_url: self.effective_base_url(e),
            key_env: e.key_env.into(),
            needs_key: e.needs_key,
            key_page: e.key_page.into(),
            program: e.program.into(),
            install_hint: e.install_hint.into(),
            sign_in_hint: e.sign_in_hint.into(),
            sign_in_with: e.sign_in_with.map(str::to_string),
            default_model: e.default_model.into(),
            models,
            installed,
            ready,
            key_last4,
            status_note,
            signed_in,
            can_install: e.group == EngineGroup::Account && self.can_install(e),
            limited_until: self.limits.held(e.id).map(|h| h.until),
        }
    }

    /// Whether an AI can take a turn, as far as Catbot can see.
    pub(crate) fn is_ready(&self, e: &StaticEngine) -> bool {
        match e.group {
            EngineGroup::Api => self.key_of(e).is_some(),
            EngineGroup::Local => true,
            EngineGroup::Account => self.program_of(e).is_some() && self.signed_in(e) != Some(false),
        }
    }

    /// The saved key, else the environment's.
    pub(crate) fn key_of(&self, e: &StaticEngine) -> Option<String> {
        self.secrets.saved(e.id).or_else(|| self.parts.homes.var(e.key_env)?.into_string().ok()).filter(|k| !k.trim().is_empty())
    }

    pub(crate) fn program_of(&self, e: &StaticEngine) -> Option<PathBuf> {
        let homes = &self.parts.homes;
        if e.id == engine_claude::ENGINE_ID {
            return engine_claude::locate(homes).and_then(|mut all| all.drain(..).next());
        }
        if let Some(named) = homes.named_program(e.id) {
            return named;
        }
        let downloaded = || {
            let download = pinned(e.id)?;
            let program = download.asset()?.cmd;
            // Catbot's own copy, else the one the older Catbot downloaded: the same checked file.
            let older = homes.user.join(".local/share/catbot/agents").join(e.id).join(download.version);
            [engine_setup::folder(homes, e.id, download.version), older].into_iter().map(|dir| dir.join(program)).find(|p| p.is_file())
        };
        // On the PATH, "antigravity" is the person's editor, not the program that speaks ACP.
        if e.id == "antigravity" { downloaded() } else { homes.find_program(e.program).or_else(downloaded) }
    }

    /// Whether an account program is signed in. None when Catbot can't tell.
    fn signed_in(&self, e: &StaticEngine) -> Option<bool> {
        let homes = &self.parts.homes;
        let there = |path: PathBuf| path.metadata().is_ok_and(|m| m.is_file() && m.len() > 0);
        let noted = there(self.sign_in_note(e.id));
        match e.id {
            "claude" => engine_claude::signed_in(homes),
            "codex" => Some(engine_codex::signed_in(homes)),
            "chatgpt" => Some(self.parts.plan.signed_in()),
            "pi" => engine_pi::signed_in(homes),
            // Its token is a file in Catbot's own profile; it has had two names.
            "antigravity" => {
                let kept = homes.agent(e.id).join("profile/antigravity-acp");
                Some(noted || ["antigravity-oauth-token", "antigravity-oauth-token-unified"].iter().any(|f| there(kept.join(f))))
            }
            "grok-cli" => (noted || there(homes.grok().join("auth.json"))).then_some(true),
            "muse-code" => (noted || homes.var("META_API_KEY").is_some() || there(homes.config().join("muse/auth.json"))).then_some(true),
            _ => noted.then_some(true),
        }
    }

    /// Catbot's note that it signed a program in, for those that keep their sign-in out of sight.
    pub(crate) fn sign_in_note(&self, engine_id: &str) -> PathBuf {
        self.parts.homes.agent(engine_id).join("signed-in-cli")
    }

    pub(crate) fn effective_base_url(&self, e: &StaticEngine) -> String {
        if let Some(set) = self.url_overrides.lock().unwrap_or_else(|e| e.into_inner()).get(e.id) {
            return set.clone();
        }
        let variable = format!("CATBOT_ENGINE_URL_{}", e.id.to_ascii_uppercase().replace('-', "_"));
        self.parts.homes.var(&variable).and_then(|v| v.into_string().ok()).unwrap_or_else(|| e.base_url.to_string())
    }
}
