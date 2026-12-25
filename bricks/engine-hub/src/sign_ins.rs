//! Signing in from Catbot: each AI's own way, shown to the page in one form.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use engine_kit::AbortOnDrop;
use serde::{Deserialize, Serialize};
use tokio::io::AsyncWriteExt;
use tokio::process::ChildStdin;
use uuid::Uuid;

use crate::catalogue::{StaticEngine, find};
use crate::{EngineError, EngineHub, EngineProtocol};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoginSessionInfo {
    pub login_id: Uuid,
    pub engine_id: String,
    pub engine_name: String,
    pub url: Option<String>,
    /// A code to type on that page.
    pub code: Option<String>,
    /// The page ends on a code to paste here.
    pub asks_code: bool,
    /// `waiting_for_browser`, `signed_in` or `failed`.
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

struct SignIn {
    info: LoginSessionInfo,
    /// The login program's input, for a code typed back to it.
    input: Option<ChildStdin>,
    _task: Option<AbortOnDrop<()>>,
}

#[derive(Default)]
pub struct SignIns(Mutex<HashMap<Uuid, SignIn>>);

impl SignIns {
    fn all(&self) -> std::sync::MutexGuard<'_, HashMap<Uuid, SignIn>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// What a way of signing in shows.
#[derive(Default)]
struct Shows {
    url: Option<String>,
    code: Option<String>,
    asks_code: bool,
    input: Option<ChildStdin>,
    task: Option<AbortOnDrop<()>>,
    /// Signed in already, with nothing to do.
    done: bool,
    /// The program opens its page itself.
    opens_itself: bool,
}

impl EngineHub {
    /// Starts signing an AI in and opens its page. `back` is Catbot's own address for the browser
    /// to come back to (`http://localhost:<port>/rpc/v1/engines/openrouter/logged-in`): only
    /// OpenRouter needs it.
    pub async fn start_login(self: &Arc<Self>, engine_id: &str, back: Option<&str>) -> Result<LoginSessionInfo, EngineError> {
        let e = find(engine_id)?;
        let trouble = |detail: String| EngineError::Unavailable { engine_id: e.id.into(), detail };
        // One at a time for each AI: a new one ends the last.
        self.sign_ins.all().retain(|_, s| s.info.engine_id != e.id);
        let login_id = Uuid::new_v4();
        let mut info = LoginSessionInfo {
            login_id,
            engine_id: e.id.into(),
            engine_name: e.name.into(),
            url: None,
            code: None,
            asks_code: false,
            status: "waiting_for_browser".into(),
            error: None,
        };
        // Kept before it starts: some end at once.
        self.sign_ins.all().insert(login_id, SignIn { info: info.clone(), input: None, _task: None });
        let shows = match self.begin(e, login_id, back).await {
            Ok(shows) => shows,
            Err(why) => {
                self.sign_ins.all().remove(&login_id);
                return Err(trouble(why));
            }
        };
        (info.url, info.code, info.asks_code) = (shows.url.clone(), shows.code, shows.asks_code);
        if let Some(kept) = self.sign_ins.all().get_mut(&login_id) {
            (info.status, info.error) = (kept.info.status.clone(), kept.info.error.clone());
            kept.info = info.clone();
            if info.status == "waiting_for_browser" {
                (kept.input, kept._task) = (shows.input, shows.task);
            }
        }
        if shows.done {
            self.end_login(login_id, Ok(()));
            info.status = "signed_in".into();
        }
        if let Some(url) = info.url.as_deref().filter(|u| u.starts_with("https://") && !shows.opens_itself) {
            (self.parts.open_page)(url);
        }
        Ok(info)
    }

    async fn begin(self: &Arc<Self>, e: &'static StaticEngine, login_id: Uuid, back: Option<&str>) -> Result<Shows, String> {
        let hub = Arc::downgrade(self);
        let ended = move |done: Result<(), String>| {
            if let Some(hub) = hub.upgrade() {
                hub.end_login(login_id, done);
            }
        };
        if e.id == "openrouter" {
            let back = back.ok_or("Sign in to OpenRouter on the computer Catbot runs on.")?;
            return Ok(Shows { url: Some(self.parts.openrouter.start(back)?), ..Shows::default() });
        }
        if e.id == engine_codex::CHATGPT {
            let plan = self.parts.plan.clone();
            let url = self
                .parts
                .plan
                .start(move || {
                    let failed = || plan.snapshot()["signIn"]["message"].as_str().unwrap_or("ChatGPT didn't confirm it.").to_string();
                    ended(if plan.signed_in() { Ok(()) } else { Err(failed()) });
                })
                .await?;
            return Ok(Shows { url: Some(url), ..Shows::default() });
        }
        let program = self.program_of(e).ok_or_else(|| format!("Install {} first.", e.name))?;
        let homes = &self.parts.homes;
        if e.id == engine_codex::CODEX {
            let (page, task) = engine_codex::sign_in(&program, homes, ended).await?;
            return Ok(Shows { url: page.url, code: page.code, task: Some(AbortOnDrop(task)), ..Shows::default() });
        }
        if let Some(agent) = self.agent(e).filter(|a| a.profile.page_sign_in.is_some()) {
            let (page, task) = engine_acp::sign_in(&agent, ended).await?;
            let done = page.is_none();
            let (url, code) = page.map(|p| (p.url, p.code)).unzip();
            return Ok(Shows { url, code: code.flatten(), task: Some(AbortOnDrop(task)), done, ..Shows::default() });
        }
        if e.sign_in_with.is_none() || e.cli_login_args.is_empty() {
            return Err(format!("{} signs in on its own. In a terminal: {}", e.name, e.sign_in_hint));
        }
        let antigravity = e.id == "antigravity";
        let mut args = if antigravity { engine_acp::antigravity_acp(homes) } else { Vec::new() };
        args.extend(e.cli_login_args.iter().map(|a| a.to_string()));
        let env = match engine_acp::profile(e.id) {
            Some(profile) => profile.env(homes).map_err(|e| format!("Catbot couldn't make its folder: {e}"))?,
            None => Vec::new(),
        };
        // It prints other links too, and only prints Google's page where it finds no display.
        let page = if antigravity { "https://accounts.google.com/" } else { "https://" };
        let opens_itself = e.protocol == EngineProtocol::ClaudeCli || (antigravity && !cfg!(target_os = "linux"));
        let (shown, input, task) = engine_setup::sign_in(&program, &args, env, homes, page, antigravity, ended).await?;
        Ok(Shows { url: shown.url, code: shown.code, asks_code: shown.asks_code || antigravity, input, task: Some(AbortOnDrop(task)), opens_itself, ..Shows::default() })
    }

    fn end_login(&self, login_id: Uuid, done: Result<(), String>) {
        let engine_id = {
            let mut all = self.sign_ins.all();
            // Not one that was given up.
            let Some(kept) = all.get_mut(&login_id) else { return };
            kept.input = None;
            match &done {
                Ok(()) => kept.info.status = "signed_in".into(),
                Err(why) => (kept.info.status, kept.info.error) = ("failed".into(), Some(format!("The sign-in didn't finish: {why}"))),
            }
            kept.info.engine_id.clone()
        };
        if done.is_ok() {
            self.fresh(&engine_id);
            // These say so themselves; the others keep their sign-in out of sight.
            if !matches!(engine_id.as_str(), "claude" | "codex" | "chatgpt" | "openrouter") {
                let note = self.sign_in_note(&engine_id);
                let _ = note.parent().map(std::fs::create_dir_all);
                let _ = std::fs::write(note, "Catbot signed it in here.\n");
            }
        }
    }

    pub fn login_status(&self, login_id: Uuid) -> Option<LoginSessionInfo> {
        self.sign_ins.all().get(&login_id).map(|s| s.info.clone())
    }

    /// Gives up on a sign-in.
    pub fn cancel_login(&self, login_id: Uuid) {
        let gone = self.sign_ins.all().remove(&login_id);
        match gone.map(|s| s.info.engine_id).as_deref() {
            Some("chatgpt") => self.parts.plan.cancel(),
            Some("openrouter") => self.parts.openrouter.cancel(),
            _ => {}
        }
    }

    /// What the page ended on: a code for the login program, or the address it came back to.
    pub async fn submit_login_code(&self, login_id: Uuid, pasted: &str) -> Result<(), EngineError> {
        let pasted = pasted.trim();
        let (info, input) = {
            let mut all = self.sign_ins.all();
            let kept = all.get_mut(&login_id).ok_or_else(|| gone("login"))?;
            (kept.info.clone(), kept.input.take())
        };
        let trouble = |detail: &str| EngineError::Unavailable { engine_id: info.engine_id.clone(), detail: detail.into() };
        let is_address = pasted.starts_with("http://") || pasted.starts_with("https://");
        if is_address && !info.asks_code {
            self.keep_input(login_id, input);
            return engine_setup::deliver_callback(info.url.as_deref().unwrap_or_default(), pasted).await.map_err(|why| trouble(&why));
        }
        if !(4..=4096).contains(&pasted.len()) || !pasted.chars().all(|c| c.is_ascii_graphic()) {
            self.keep_input(login_id, input);
            return Err(trouble("That doesn't look like the code from the page. Copy the whole code."));
        }
        let Some(mut input) = input else { return Err(trouble("This sign-in doesn't take a code, or it has ended. Start it again.")) };
        let typed = async {
            input.write_all(format!("{pasted}\n").as_bytes()).await?;
            input.flush().await
        };
        typed.await.map_err(|_| gone(&info.engine_id))?;
        // Kept: a mistyped code is asked for again.
        self.keep_input(login_id, Some(input));
        Ok(())
    }

    fn keep_input(&self, login_id: Uuid, input: Option<ChildStdin>) {
        if let Some(kept) = self.sign_ins.all().get_mut(&login_id).filter(|s| s.info.status == "waiting_for_browser") {
            kept.input = input;
        }
    }

    /// The browser is back from OpenRouter: its code is traded for a key, kept like a pasted one.
    pub async fn openrouter_back(&self, code: &str, state: &str) -> Result<(), String> {
        let done = match self.parts.openrouter.finish(code, state).await {
            Ok(key) => self.set_api_key("openrouter", &key).map(|_| ()).map_err(|_| "Catbot got a key but couldn't keep it.".to_string()),
            Err(why) => Err(why),
        };
        let login = self.sign_ins.all().values().find(|s| s.info.engine_id == "openrouter").map(|s| s.info.login_id);
        // A visit that isn't the one waited for leaves it waiting.
        if let Some(id) = login.filter(|_| done.is_ok() || !done.as_ref().is_err_and(|w| w.contains("isn't the log-in"))) {
            self.end_login(id, done.clone());
        }
        done
    }

    /// Signs the ChatGPT plan out. False when OpenAI didn't confirm it.
    pub async fn sign_out_plan(&self) -> Result<bool, String> {
        let confirmed = self.parts.plan.sign_out().await;
        self.fresh(engine_codex::CHATGPT);
        confirmed
    }
}

fn gone(engine_id: &str) -> EngineError {
    EngineError::Unavailable { engine_id: engine_id.into(), detail: "This sign-in has already finished or stopped. Start it again.".into() }
}
