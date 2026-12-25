//! The bots' side: read a skill, offer one, run a script skill.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use async_trait::async_trait;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use turn_port::{ApprovalAnswer, ApprovalAsk, ApprovalAskPort, ToolContext, ToolDef, ToolOutput, ToolProviderPort};
use uuid::Uuid;

use crate::library::{SkillLibrary, parse};
use crate::{RunStatus, SkillDefinition, SkillRunReport, SqliteSkillsRunner, steps};

pub struct SkillTools {
    pub library: Arc<SkillLibrary>,
    runner: Arc<SqliteSkillsRunner>,
    ask: Arc<dyn ApprovalAskPort>,
    http: reqwest::Client,
}

/// Stops the running step when the turn that waits for it is dropped.
struct StopOnDrop(Arc<AtomicBool>);
impl Drop for StopOnDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

fn steps_text(skill: &SkillDefinition, from: usize) -> String {
    skill.steps.iter().enumerate().skip(from).map(|(i, s)| format!("{}. {}: {}{}", i + 1, s.name, s.action, if s.human_gate && i > from { " (asks you again first)" } else { "" })).collect::<Vec<_>>().join("\n")
}

/// "Always" is for these steps as they are: a script that changes asks again.
fn kind(skill: &SkillDefinition) -> String {
    let sum = Sha256::digest(serde_json::to_vec(&skill.steps).unwrap_or_default());
    format!("skill.run:{}:{:02x}{:02x}{:02x}{:02x}", skill.skill_id, sum[0], sum[1], sum[2], sum[3])
}

impl SkillTools {
    pub fn new(library: Arc<SkillLibrary>, runner: Arc<SqliteSkillsRunner>, ask: Arc<dyn ApprovalAskPort>, http: reqwest::Client) -> Self {
        Self { library, runner, ask, http }
    }

    fn scripts_of(&self, bot_id: &str) -> Vec<SkillDefinition> {
        let mut all = self.runner.list_skills().unwrap_or_default();
        all.retain(|s| self.runner.given(&s.skill_id).is_ok_and(|g| g.enabled && g.bot_ids.iter().any(|b| b == bot_id)));
        all
    }

    async fn allowed(&self, ctx: &ToolContext, action_kind: String, summary: String, detail: String) -> Result<(), String> {
        let ask = ApprovalAsk { ask_id: Uuid::new_v4(), turn_id: ctx.turn_id, thread_id: ctx.thread_id, bot_id: ctx.bot_id.clone(), action_kind, summary, detail, choices: vec![] };
        match self.ask.ask(ask).await {
            answer if answer.allows() => Ok(()),
            ApprovalAnswer::Deny { reason: Some(why) } => Err(format!("The person said no: {why}")),
            _ => Err("The person said no. Don't ask again unless they bring it up.".into()),
        }
    }

    async fn offer(&self, ctx: &ToolContext, text: &str) -> Result<String, String> {
        let skill = parse(text)?;
        let there = self.library.get(&skill.name).ok();
        let summary = if there.is_some() { format!("Replace the skill “{}” in your library", skill.name) } else { format!("Save the skill “{}”", skill.name) };
        self.allowed(ctx, "skill.save".into(), summary, text.trim().into()).await?;
        if self.library.get(&skill.name).ok() != there {
            return Err("that skill was changed meanwhile, so nothing was saved".into());
        }
        let saved = self.library.save(text, &ctx.bot_id, true, there.is_some())?;
        let mut bots = saved.bot_ids;
        if !bots.contains(&ctx.bot_id) {
            bots.push(ctx.bot_id.clone());
        }
        self.library.change(&skill.name, Some(true), Some(bots))?;
        Ok(format!("Saved the skill {}, and it's on for you.", skill.name))
    }

    /// Runs the steps from the start, or goes on with a run that stopped, up to the next question.
    async fn go(&self, ctx: &ToolContext, skill: &SkillDefinition, run: Option<Uuid>) -> Result<SkillRunReport, String> {
        let stopped = Arc::new(AtomicBool::new(false));
        let _stop = StopOnDrop(Arc::clone(&stopped));
        let (runner, http, now) = (Arc::clone(&self.runner), self.http.clone(), tokio::runtime::Handle::current());
        let (folder, bot, id) = (ctx.workspace_dir.clone(), ctx.bot_id.clone(), skill.skill_id.clone());
        tokio::task::spawn_blocking(move || {
            let step = |_: usize, s: &crate::SkillStep| if stopped.load(Ordering::SeqCst) { Err("stopped".into()) } else { steps::run(&s.action, &folder, &http, &now, &stopped) };
            match run {
                Some(run) => runner.resume_run(run, step),
                None => runner.start_run(&id, &bot, step),
            }
        })
        .await
        .map_err(|_| "the skill broke off".to_string())?
        .map_err(|e| e.to_string())
    }

    async fn run(&self, ctx: &ToolContext, args: &Value) -> Result<String, String> {
        let named = args["name"].as_str().unwrap_or_default().trim();
        let mut run = None;
        let (mut id, mut from) = (named.to_string(), 0);
        if let Some(given) = args["run_id"].as_str().filter(|r| !r.trim().is_empty()) {
            let given = Uuid::parse_str(given.trim()).map_err(|_| "that isn't a run's id")?;
            let (bot, skill, step, open) = self.runner.run_info(given).map_err(|e| e.to_string())?;
            if bot != ctx.bot_id || !open {
                return Err("that run isn't yours, or it's finished".into());
            }
            (run, id, from) = (Some(given), skill, step);
        }
        let find = || self.scripts_of(&ctx.bot_id).into_iter().find(|s| s.skill_id == id || s.name == id);
        let skill = find().ok_or_else(|| format!("you have no script skill called {id:?}"))?;
        // Every step is checked before any runs.
        for s in &skill.steps {
            steps::read(&s.action).map_err(|why| format!("step “{}” can't run: {why}", s.name))?;
        }
        let folder = ctx.workspace_dir.display();
        loop {
            let doing = if run.is_some() { format!("Go on with the skill “{}” from step {}", skill.name, from + 1) } else { format!("Run the skill “{}”", skill.name) };
            // A step that wants the person's judgement is asked about even with "Always".
            let gate = run.is_some() && skill.steps.get(from).is_some_and(|s| s.human_gate);
            let kind = if gate { format!("skill.gate:{}:{from}:{}", skill.skill_id, Uuid::new_v4()) } else { kind(&skill) };
            let said = self.allowed(ctx, kind, doing, format!("In the folder {folder}:\n{}", steps_text(&skill, from))).await;
            if let Err(why) = said {
                return Err(match run {
                    Some(run) => format!("{why}\nSteps done: {from} of {}. The run can go on later with run_id {run}.", skill.steps.len()),
                    None => why,
                });
            }
            let now = find().map(|s| s.steps);
            if now.as_ref() != Some(&skill.steps) {
                return Err("the skill was changed or switched off meanwhile, so nothing was run".into());
            }
            let report = self.go(ctx, &skill, run).await?;
            (run, from) = (Some(report.run_id), report.completed_steps);
            match report.status {
                RunStatus::WaitingForHuman => continue,
                RunStatus::Completed => return Ok(format!("All {} steps are done.\n{}", skill.steps.len(), self.runner.outputs(report.run_id))),
                _ => {
                    let name = skill.steps.get(from).map(|s| s.name.as_str()).unwrap_or("?");
                    return Err(format!("Step {} (“{name}”) failed: {}\nThe steps before it are done. Once it's put right, go on from there with run_id {}.", from + 1, report.error.unwrap_or_default(), report.run_id));
                }
            }
        }
    }
}

#[async_trait]
impl ToolProviderPort for SkillTools {
    fn provider_id(&self) -> &str {
        "skills-runner"
    }

    async fn tools(&self, ctx: &ToolContext) -> Vec<ToolDef> {
        let def = |name: &str, description: String, parameters: Value| ToolDef { name: name.into(), description, parameters };
        let mut out = vec![def(
            "skill_offer",
            "Offer a skill: when you've worked out a way of doing a job that will come up again, give a whole SKILL.md (YAML at the top between --- lines with a lowercase-hyphenated name and a one-sentence description of when to use it, then the instructions). The person sees it and it's saved only if they approve. Offer one only when it's clearly worth keeping.".into(),
            json!({ "type": "object", "properties": { "text": { "type": "string" } }, "required": ["text"] }),
        )];
        let mine = self.library.of_bot(&ctx.bot_id);
        if !mine.is_empty() {
            let names: Vec<&str> = mine.iter().map(|s| s.name.as_str()).collect();
            out.push(def(
                "skill_read",
                format!("Read one of your skills before you do a job it covers: {}.", names.join(", ")),
                json!({ "type": "object", "properties": { "name": { "type": "string", "enum": names }, "file": { "type": "string", "description": "A file beside the skill's SKILL.md, as the skill names it." } }, "required": ["name"] }),
            ));
        }
        let scripts = self.scripts_of(&ctx.bot_id);
        if !scripts.is_empty() {
            let lines: Vec<String> = scripts.iter().map(|s| format!("{}: {}", s.skill_id, s.description)).collect();
            out.push(def(
                "skill_run",
                format!("Run a script skill: fixed steps, one after another, in your folder. The person sees the steps and approves first. After a failed step, put it right and give run_id to go on from there.\n{}", lines.join("\n")),
                json!({ "type": "object", "properties": { "name": { "type": "string" }, "run_id": { "type": "string" } } }),
            ));
        }
        out
    }

    async fn call(&self, ctx: &ToolContext, tool: &str, args: &Value) -> ToolOutput {
        let text = |name: &str| args[name].as_str().unwrap_or_default().trim();
        let done = match tool {
            "skill_read" => self.library.read(&ctx.bot_id, text("name"), text("file")),
            "skill_offer" => self.offer(ctx, text("text")).await,
            "skill_run" => self.run(ctx, args).await,
            other => Err(format!("unknown skill tool {other}")),
        };
        match done {
            Ok(text) => ToolOutput::ok(text),
            Err(why) => ToolOutput::failed(why),
        }
    }
}
