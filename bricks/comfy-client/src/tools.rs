//! The bots' side. Looking around runs at once; running a workflow or stopping a job asks.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use approval_port::fence_untrusted;
use async_trait::async_trait;
use comfy_graph::convert;
use serde_json::{Value, json};
use turn_port::{ApprovalAnswer, ApprovalAsk, ApprovalAskPort, ToolContext, ToolDef, ToolOutput, ToolProviderPort};
use uuid::Uuid;

use crate::api;
use crate::runs::{Comfy, Job, Upload};

/// What a bot is shown of an answer.
const MOST_ANSWER: usize = 30_000;
/// How long a call waits for its job. A longer one goes on, and `comfy_result` picks it up.
const WAIT: Duration = Duration::from_secs(5 * 60);
const MAX_UPLOAD_BYTES: u64 = 50 * 1024 * 1024;

pub struct ComfyTools {
    comfy: Arc<Comfy>,
    ask: Arc<dyn ApprovalAskPort>,
}

fn pretty(v: &Value) -> String {
    let text = serde_json::to_string_pretty(v).unwrap_or_default();
    let text = if text.chars().count() > MOST_ANSWER { text.chars().take(MOST_ANSWER).collect::<String>() + "\n(cut short)" } else { text };
    // Node, model and workflow names come from files other people made.
    fence_untrusted("ComfyUI", &text)
}

/// A picture inside the bot's own folder, however it's linked.
fn picture_in(path: &Path, folder: &Path) -> Result<PathBuf, String> {
    let home = folder.canonicalize().map_err(|_| "your folder isn't readable")?;
    let real = home.join(path).canonicalize().map_err(|_| format!("there's no picture at {}", path.display()))?;
    if !real.starts_with(&home) {
        return Err("only pictures inside your own folder can go to ComfyUI".into());
    }
    let meta = std::fs::metadata(&real).map_err(|e| format!("couldn't read {}: {e}", real.display()))?;
    if !meta.is_file() || !api::mime_of(&real.to_string_lossy()).starts_with("image/") {
        return Err(format!("{} isn't a picture", path.display()));
    }
    if meta.len() > MAX_UPLOAD_BYTES {
        return Err(format!("{} is too large: 50 MB at most", path.display()));
    }
    Ok(real)
}

impl ComfyTools {
    pub fn new(comfy: Arc<Comfy>, ask: Arc<dyn ApprovalAskPort>) -> Self {
        Self { comfy, ask }
    }

    async fn allowed(&self, ctx: &ToolContext, kind: &str, summary: String, detail: String) -> Result<(), String> {
        let ask = ApprovalAsk { ask_id: Uuid::new_v4(), turn_id: ctx.turn_id, thread_id: ctx.thread_id, bot_id: ctx.bot_id.clone(), action_kind: kind.into(), summary, detail, choices: vec![] };
        match self.ask.ask(ask).await {
            answer if answer.allows() => {}
            ApprovalAnswer::Deny { reason: Some(why) } => return Err(format!("The person said no: {why}")),
            _ => return Err("The person said no. Don't ask again unless they bring it up.".into()),
        }
        if !self.comfy.has(&self.comfy.settings(), &ctx.bot_id) {
            return Err("ComfyUI was switched off for you meanwhile, so nothing was done".into());
        }
        Ok(())
    }

    async fn run(&self, ctx: &ToolContext, args: &Value) -> Result<ToolOutput, String> {
        let s = self.comfy.settings();
        let at = self.comfy.at(&s);
        let named = args["workflow"].as_str().map(str::trim).filter(|w| !w.is_empty());
        let built = args.get("graph").filter(|g| g.is_object());
        let (mut graph, title) = match (named, built) {
            (Some(_), Some(_)) => return Err("give a saved workflow or a graph, not both".into()),
            (None, None) => return Err("give workflow (a saved one's name) or graph".into()),
            (Some(name), None) => (api::runnable(at, name).await?, format!("the saved workflow “{name}”")),
            (None, Some(graph)) => {
                if !convert::is_run_form(graph) {
                    return Err("graph is ComfyUI's API form: node id to {class_type, inputs}".into());
                }
                let info = at.object_info().await?;
                if let Some((id, n)) = graph.as_object().into_iter().flatten().find(|(_, n)| info.get(n["class_type"].as_str().unwrap_or_default()).is_none()) {
                    return Err(format!("node {id}: ComfyUI has no node {} (comfy_nodes finds them)", n["class_type"]));
                }
                (graph.clone(), "a workflow the bot built".into())
            }
        };
        let mut lines = Vec::new();
        if let Some(why) = args["why"].as_str().map(str::trim).filter(|w| !w.is_empty()) {
            lines.push(format!("Why: {why}"));
        }
        if let Some(set) = args["set"].as_object() {
            convert::set_values(&mut graph, set)?;
            lines.extend(set.iter().map(|(at, v)| format!("Set {at} = {v}")));
        }
        let mut pictures = Vec::new();
        for (to, path) in args["pictures"].as_object().into_iter().flatten() {
            let real = picture_in(Path::new(path.as_str().unwrap_or_default()), &ctx.workspace_dir).map_err(|why| format!("{to}: {why}"))?;
            let (node, input) = to.split_once('.').filter(|(n, _)| graph.get(n).is_some()).ok_or_else(|| format!("{to:?} isn't an input of this workflow (\"node id.input\")"))?;
            // Read now: the picture on the card is the one that goes.
            let bytes = std::fs::read(&real).map_err(|e| format!("couldn't read {}: {e}", real.display()))?;
            lines.push(format!("Picture {} into {to}", real.display()));
            pictures.push(Upload { node: node.into(), input: input.into(), name: real.file_name().unwrap_or_default().to_string_lossy().into_owned(), bytes });
        }
        lines.push(format!("\nAll of it, node by node:\n{}", api::outline(&graph).join("\n")));
        self.allowed(ctx, "comfy.run", format!("Run {title} in ComfyUI"), lines.join("\n")).await?;
        let id = self.comfy.queue(&ctx.bot_id, graph, pictures, Some(ctx.workspace_dir.clone())).await?;
        let job = self.comfy.job(&id).ok_or("the job is gone")?;
        self.result(&id, &job, WAIT).await
    }

    /// What a job made: shown in the chat, with its copies in the bot's folder named.
    async fn result(&self, id: &str, job: &Job, limit: Duration) -> Result<ToolOutput, String> {
        let made = match self.comfy.wait(job, limit).await {
            None => return Ok(ToolOutput::ok(format!("Job {id} is still going. Look again later with comfy_result."))),
            Some(done) => done.map_err(|why| fence_untrusted("ComfyUI", &why))?,
        };
        if made.is_empty() {
            return Ok(ToolOutput::ok("It finished but saved nothing. Does the workflow end in a Save node?"));
        }
        let names = made.iter().map(|m| m.path.as_ref().map(|p| p.display().to_string()).unwrap_or_else(|| m.name.clone())).collect::<Vec<_>>().join(", ");
        Ok(ToolOutput { ok: true, text: format!("Job {id} finished. It's shown in the chat, and saved in your folder: {names}"), assets: made.iter().map(|m| m.asset_id).collect() })
    }

    async fn work(&self, ctx: &ToolContext, tool: &str, args: &Value) -> Result<ToolOutput, String> {
        let s = self.comfy.settings();
        if !self.comfy.has(&s, &ctx.bot_id) {
            return Err("ComfyUI isn't switched on for you".into());
        }
        let text = |name: &str| args[name].as_str().map(str::trim).filter(|v| !v.is_empty());
        if tool == "comfy_result" {
            let id = text("job").ok_or("which job?")?;
            let job = self.comfy.job(id).filter(|j| j.bot_id == ctx.bot_id).ok_or("you have no such job since Catbot started")?;
            return self.result(id, &job, Duration::from_secs(60)).await;
        }
        self.comfy.ready(&s).await?;
        let at = self.comfy.at(&s);
        let found = match tool {
            "comfy_run" => return self.run(ctx, args).await,
            "comfy_cancel" => {
                let job = text("job").ok_or("which job? (comfy_status lists them)")?;
                self.allowed(ctx, "comfy.cancel", "Stop a ComfyUI job".into(), format!("Job {job}")).await?;
                self.comfy.cancel(job).await?;
                return Ok(ToolOutput::ok(format!("Stopped job {job}.")));
            }
            "comfy_status" => {
                let stats = api::get(at, "/system_stats").await?;
                let queue = api::get(at, "/queue").await?;
                let jobs = |key: &str| queue[key].as_array().into_iter().flatten().map(|q| json!({ "job": q[1], "nodes": q[2].as_object().map(|g| g.len()) })).collect::<Vec<_>>();
                let cards: Vec<Value> = stats["devices"].as_array().into_iter().flatten().map(|d| json!({ "name": d["name"], "vram_total_mb": d["vram_total"].as_u64().map(|v| v >> 20), "vram_free_mb": d["vram_free"].as_u64().map(|v| v >> 20) })).collect();
                json!({ "comfyui": stats["system"]["comfyui_version"], "devices": cards, "running": jobs("queue_running"), "waiting": jobs("queue_pending") })
            }
            "comfy_models" => match text("folder") {
                None => api::get(at, "/models").await?,
                Some(folder) => {
                    if !folder.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
                        return Err("a folder is one word, like checkpoints or loras".into());
                    }
                    let found = api::get(at, &format!("/models/{folder}")).await?;
                    if found.is_null() {
                        return Err(format!("ComfyUI has no model folder {folder}; comfy_models with no folder lists them"));
                    }
                    found
                }
            },
            "comfy_nodes" => {
                let info = at.object_info().await?;
                match text("name") {
                    Some(n) => api::node_summary(n, info.get(n).ok_or_else(|| format!("ComfyUI has no node {n}; find one with query"))?),
                    None => {
                        let q = text("query").unwrap_or_default().to_lowercase();
                        let has = |v: &Value| v.as_str().is_some_and(|x| x.to_lowercase().contains(&q));
                        let found: Vec<Value> = info.as_object().into_iter().flatten().filter(|(n, d)| n.to_lowercase().contains(&q) || has(&d["display_name"]) || has(&d["category"])).take(60).map(|(n, d)| json!({ "name": n, "display_name": d["display_name"], "category": d["category"] })).collect();
                        json!({ "found": found })
                    }
                }
            }
            "comfy_workflows" => match text("name") {
                None => json!({ "workflows": api::workflow_names(at).await? }),
                Some(n) => {
                    let graph = api::runnable(at, n).await?;
                    json!({ "workflow": n, "nodes": api::outline(&graph), "settable": convert::settable(&graph) })
                }
            },
            other => return Err(format!("unknown ComfyUI tool {other}")),
        };
        Ok(ToolOutput::ok(pretty(&found)))
    }
}

#[async_trait]
impl ToolProviderPort for ComfyTools {
    fn provider_id(&self) -> &str {
        "comfy-client"
    }

    async fn tools(&self, ctx: &ToolContext) -> Vec<ToolDef> {
        if !self.comfy.has(&self.comfy.settings(), &ctx.bot_id) {
            return vec![];
        }
        let def = |name: &str, description: &str, properties: Value, required: &[&str]| ToolDef { name: name.into(), description: description.into(), parameters: json!({ "type": "object", "properties": properties, "required": required }) };
        let word = json!({ "type": "string" });
        vec![
            def("comfy_status", "ComfyUI on this computer: its version, the graphics card and free memory, and its queue (what's running and waiting, by job id).", json!({}), &[]),
            def("comfy_models", "The model files ComfyUI has. With no folder, the kinds of model (checkpoints, loras, vae and so on); with one, its files.", json!({ "folder": word }), &[]),
            def("comfy_nodes", "ComfyUI's node types, for building a workflow: query finds them by name or category; name gives one node's inputs (with their kinds, defaults and choices) and outputs.", json!({ "query": word, "name": word }), &[]),
            def("comfy_workflows", "The person's saved ComfyUI workflows. With a name: what it does, node by node (its ids), and the values you can set (\"node id.input\": prompts, seeds, sizes, steps, models, input pictures).", json!({ "name": word }), &[]),
            def(
                "comfy_run",
                "Run a workflow in ComfyUI: this is how you make a realistic, painted or photographic picture, or a video. Catbot starts ComfyUI if it isn't running (the first call can take a minute). A saved one by name (workflow) with any values changed (set: {\"6.text\": \"a red barn\", \"3.seed\": 42}), or one you built (graph: ComfyUI's API form, node id to {class_type, inputs}, a wire being [node id, output index]; check node inputs with comfy_nodes). pictures puts pictures from your folder into LoadImage inputs: {\"10.image\": \"attachments/barn.png\"}. Say in why what it's for. The person sees exactly what will run and approves it first; what it makes is shown in the chat.",
                json!({ "workflow": word, "set": { "type": "object" }, "graph": { "type": "object" }, "pictures": { "type": "object" }, "why": word }),
                &[],
            ),
            def("comfy_result", "What one of your ComfyUI jobs made, when it was still going the last time you looked.", json!({ "job": word }), &["job"]),
            def("comfy_cancel", "Stop a ComfyUI job, running or waiting, by its id from comfy_status. The person approves it first.", json!({ "job": word }), &["job"]),
        ]
    }

    async fn call(&self, ctx: &ToolContext, tool: &str, args: &Value) -> ToolOutput {
        self.work(ctx, tool, args).await.unwrap_or_else(ToolOutput::failed)
    }
}
