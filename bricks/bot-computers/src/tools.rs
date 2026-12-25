//! The bots' side. Nothing here asks: what a bot does inside its own box is free.

use std::sync::Arc;
use std::time::Duration;

use approval_port::fence_untrusted;
use async_trait::async_trait;
use serde_json::{Value, json};
use turn_port::{ApprovalAnswer, ApprovalAsk, ApprovalAskPort, ToolContext, ToolDef, ToolOutput, ToolProviderPort};
use uuid::Uuid;

use crate::SecretSource;
use crate::boxes::{Computers, Entry, container};
use crate::plan::{HEIGHT, MOST_OUTPUT, MOST_SECONDS, WIDTH, Work, plan, shell_report};
use crate::program::NONE;

/// Puts a screenshot (JPEG) on the Asset Bus; its id.
pub type KeepScreen = Arc<dyn Fn(&[u8]) -> Result<Uuid, String> + Send + Sync>;

pub struct ComputerTools {
    computers: Arc<Computers>,
    secrets: Arc<dyn SecretSource>,
    ask: Arc<dyn ApprovalAskPort>,
    keep: KeepScreen,
}

struct HandBack<'a>(&'a Computers, &'a str);
impl Drop for HandBack<'_> {
    fn drop(&mut self) {
        let _ = self.0.hold(self.1, false);
    }
}

fn about(e: &Entry) -> String {
    let reach = match (e.network.as_str(), e.sites.is_empty()) {
        ("listed", false) => format!(" It can reach only these sites (and their subdomains), through its proxy: {}. Others are refused.", e.sites.join(", ")),
        ("open", _) => String::new(),
        _ => " It can't reach the internet.".into(),
    };
    format!("your own computer: a Debian Linux desktop ({WIDTH}×{HEIGHT} screen, Chromium, user `bot` with sudo). It's yours alone: none of the person's files are on it, and nothing you do on it needs asking. The person can watch it live.{reach}")
}

impl ComputerTools {
    pub fn new(computers: Arc<Computers>, secrets: Arc<dyn SecretSource>, ask: Arc<dyn ApprovalAskPort>, keep: KeepScreen) -> Self {
        Self { computers, secrets, ask, keep }
    }

    async fn ask_help(&self, ctx: &ToolContext, reason: &str) -> Result<String, String> {
        const DONE: &str = "Done, carry on";
        self.computers.hold(&ctx.bot_id, true)?;
        // However this ends, a stopped turn too, the computer doesn't stay held.
        let _back = HandBack(&self.computers, &ctx.bot_id);
        let ask = ApprovalAsk {
            ask_id: Uuid::new_v4(),
            turn_id: ctx.turn_id,
            thread_id: ctx.thread_id,
            bot_id: ctx.bot_id.clone(),
            action_kind: "computer.help".into(),
            summary: format!("Take over its computer: {reason}"),
            detail: "Open the bot's computer and do what's needed. The bot waits until you say you're done.".into(),
            choices: vec![DONE.into(), "I can't".into()],
        };
        // Handing it back by the computer's own button counts as done.
        let answer = tokio::select! {
            answer = self.ask.ask(ask) => answer,
            true = self.computers.wait_while_held(&ctx.bot_id) => ApprovalAnswer::AllowOnce,
        };
        match answer {
            ApprovalAnswer::Choice { text } if text != DONE => Err(format!("The person answered: {text}. Carry on without it if you can, or say what's needed and stop.")),
            ApprovalAnswer::Deny { reason } => Err(format!("The person didn't take over{}. Carry on without it if you can, or say what's needed and stop.", reason.map(|r| format!(": {r}")).unwrap_or_default())),
            _ => Ok("The person handed the computer back. Take a screenshot to see where things stand before going on.".into()),
        }
    }

    async fn work(&self, ctx: &ToolContext, tool: &str, args: &Value) -> Result<ToolOutput, String> {
        let bot = &ctx.bot_id;
        self.computers.entry(bot).ok_or("you have no computer")?;
        if tool == "computer_ask_help" {
            let reason = args["reason"].as_str().map(str::trim).filter(|r| !r.is_empty()).unwrap_or("it's stuck");
            return self.ask_help(ctx, reason).await.map(ToolOutput::ok);
        }
        let work = plan(tool, args)?;
        if self.computers.program.name().is_none() {
            return Err(format!("your computer can't run: {NONE}"));
        }
        if !self.computers.wait_while_held(bot).await {
            return Err("the person has had your computer for two hours; carry on without it or stop".into());
        }
        if !self.computers.image.ready(&self.computers.program).await {
            let (computers, bot) = (Arc::clone(&self.computers), bot.clone());
            tokio::spawn(async move { computers.start(&bot).await });
            return Err("your computer is being set up for the first time; that takes a few minutes. Try again shortly".into());
        }
        self.computers.start(bot).await.map_err(|e| format!("your computer didn't start: {e}"))?;
        self.computers.used(bot);
        // Read only now, just before they're handed over, and blanked out of what comes back.
        let secrets = match &work {
            Work::Shell { secrets, .. } if !secrets.is_empty() => self.secrets.read(bot, secrets, "command").await?,
            Work::SecretFile { reference, .. } => self.secrets.read(bot, &[("SECRET".into(), reference.clone())], "file").await?,
            _ => vec![],
        };
        let done = self.inside(bot, work, &secrets).await;
        self.computers.used(bot);
        match done {
            Ok(mut out) => {
                out.text = self.secrets.scrub(&out.text, &secrets);
                Ok(out)
            }
            Err(why) => Err(self.secrets.scrub(&why, &secrets)),
        }
    }

    async fn inside(&self, bot_id: &str, work: Work, secrets: &[(String, String)]) -> Result<ToolOutput, String> {
        let (p, name) = (&self.computers.program, container(bot_id));
        match work {
            Work::Shell { command, seconds, .. } => {
                let secs = seconds.to_string();
                let mut args = vec!["exec", "-u", "bot", "-w", "/home/bot", "-e", "DISPLAY=:1"];
                // `-e NAME` takes the value from the program's own environment, so it shows in no
                // command line.
                for (key, _) in secrets {
                    args.extend(["-e", key.as_str()]);
                }
                args.extend([name.as_str(), "timeout", "-k", "5", &secs, "bash", "-lc", &command]);
                let ran = p.run_with(&args, Duration::from_secs(seconds + 30), secrets, None).await?;
                // What a page or a download prints isn't the person speaking.
                Ok(ToolOutput { ok: ran.ok(), text: fence_untrusted("your computer", &shell_report(&ran, seconds)), assets: vec![] })
            }
            Work::SecretFile { path, .. } => {
                let value = secrets.first().map(|(_, v)| v.as_bytes()).unwrap_or_default();
                let script = r#"umask 077; case "$1" in "~/"*) set -- "$HOME/${1#\~/}";; esac; mkdir -p "$(dirname "$1")" && cat > "$1" && chmod 600 "$1""#;
                let ran = p.run_with(&["exec", "-i", "-u", "bot", "-w", "/home/bot", &name, "sh", "-c", script, "secret", &path], Duration::from_secs(60), &[], Some(value)).await?;
                if !ran.ok() {
                    return Err(format!("the file wasn't written: {}", ran.why()));
                }
                Ok(ToolOutput::ok(format!("Put the secret into {path}. Its value isn't shown here.")))
            }
            Work::Screen { args: keys, said } => {
                let mut args = vec!["exec", "-u", "bot", "-e", "DISPLAY=:1", &name, "xdotool"];
                args.extend(keys.iter().map(String::as_str));
                p.must(&args, Duration::from_secs(60)).await.map_err(|e| format!("that didn't work: {e}"))?;
                Ok(ToolOutput::ok(said))
            }
            Work::Screenshot => {
                let ran = p.run(&["exec", "-u", "bot", "-e", "DISPLAY=:1", &name, "import", "-window", "root", "-quality", "70", "jpg:-"], Duration::from_secs(30)).await?;
                if !ran.ok() || ran.out.is_empty() {
                    return Err(format!("the screenshot didn't work: {}", ran.why()));
                }
                Ok(ToolOutput { ok: true, text: format!("The screen ({WIDTH}×{HEIGHT})."), assets: vec![(self.keep)(&ran.out)?] })
            }
            Work::Open(url) => {
                let args = ["exec", "-d", "-u", "bot", "-e", "DISPLAY=:1", &name, "chromium", "--no-sandbox", "--test-type", "--no-first-run", "--no-default-browser-check", "--hide-crash-restore-bubble", &url];
                p.must(&args, Duration::from_secs(30)).await.map_err(|e| format!("the browser didn't open it: {e}"))?;
                Ok(ToolOutput::ok(format!("Opened {url} in the browser. Take a screenshot to see it.")))
            }
        }
    }
}

#[async_trait]
impl ToolProviderPort for ComputerTools {
    fn provider_id(&self) -> &str {
        "bot-computers"
    }

    async fn tools(&self, ctx: &ToolContext) -> Vec<ToolDef> {
        let Some(e) = self.computers.entry(&ctx.bot_id) else { return vec![] };
        let about = about(&e);
        let secrets = self.secrets.allowed(&ctx.bot_id);
        let def = |name: &str, description: String, properties: Value, required: &[&str]| ToolDef { name: name.into(), description, parameters: json!({ "type": "object", "properties": properties, "required": required }) };
        let mut run = json!({
            "command": { "type": "string", "description": "The command, run with bash -lc" },
            "timeout_seconds": { "type": "integer", "description": format!("Stop it after this many seconds (default 120, at most {MOST_SECONDS})") },
        });
        if secrets {
            run["secrets"] = json!({
                "type": "object",
                "additionalProperties": { "type": "string" },
                "description": "Secrets for this command, as environment variables: {\"GH_TOKEN\": \"op://Bots/GitHub/token\"}. References come from secrets_list. You don't see the values: they're blanked out of what comes back.",
            });
        }
        let mut all = vec![
            def("computer_run", format!("Run a shell command (bash) on {about} It starts in /home/bot; what you make there stays between runs. Output is cut to its last {MOST_OUTPUT} characters."), run, &["command"]),
            def(
                "computer_screen",
                format!("See and use the screen of your own computer. Take a screenshot first, then click, type, press keys or scroll; screenshot again to see what happened. x runs 0–{} left to right, y 0–{} top to bottom.", WIDTH - 1, HEIGHT - 1),
                json!({
                    "action": { "type": "string", "enum": ["screenshot", "click", "double_click", "right_click", "move", "drag", "type", "key", "scroll"] },
                    "x": { "type": "integer" },
                    "y": { "type": "integer" },
                    "to_x": { "type": "integer", "description": "Where a drag ends" },
                    "to_y": { "type": "integer", "description": "Where a drag ends" },
                    "text": { "type": "string", "description": "What to type" },
                    "keys": { "type": "string", "description": "Keys to press, xdotool's names, one press per word: \"ctrl+l\", \"Return\", \"ctrl+shift+t Tab\"" },
                    "direction": { "type": "string", "enum": ["up", "down", "left", "right"] },
                    "amount": { "type": "integer", "description": "How many notches to scroll (default 3)" },
                }),
                &["action"],
            ),
            def("computer_open", "Open a web address in the browser on your own computer.".into(), json!({ "url": { "type": "string", "description": "An http or https address" } }), &["url"]),
            def(
                "computer_ask_help",
                "Ask the person to take over your own computer when you're stuck at something only they should do: a sign-in, a two-step code, a CAPTCHA, a payment or a choice that's theirs. Never try to get past a CAPTCHA yourself. You wait until they hand it back; then take a screenshot.".into(),
                json!({ "reason": { "type": "string", "description": "What they need to do, in a few words: \"sign in to GitHub\"" } }),
                &["reason"],
            ),
        ];
        if secrets {
            all.push(def(
                "secret_to_file",
                "Put a secret into a file on your own computer, readable only by you there. You don't see its value.".into(),
                json!({ "reference": { "type": "string", "description": "From secrets_list: op://Vault/Item/field" }, "path": { "type": "string", "description": "Where on your computer, such as ~/.netrc" } }),
                &["reference", "path"],
            ));
        }
        all
    }

    async fn call(&self, ctx: &ToolContext, tool: &str, args: &Value) -> ToolOutput {
        self.work(ctx, tool, args).await.unwrap_or_else(ToolOutput::failed)
    }
}
