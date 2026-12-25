//! The bots' side: ask for a picture.

use std::sync::Arc;

use async_trait::async_trait;
use serde_json::{Value, json};
use turn_port::{ApprovalAnswer, ApprovalAsk, ApprovalAskPort, ToolContext, ToolDef, ToolOutput, ToolProviderPort};
use uuid::Uuid;

use crate::pictures::Pictures;

pub struct PictureTools {
    pictures: Arc<Pictures>,
    ask: Arc<dyn ApprovalAskPort>,
}

impl PictureTools {
    pub fn new(pictures: Arc<Pictures>, ask: Arc<dyn ApprovalAskPort>) -> Self {
        Self { pictures, ask }
    }

    /// The drawer the person agreed to.
    async fn chosen(&self, ctx: &ToolContext, prompt: &str) -> Result<String, String> {
        let who = self.pictures.who();
        let set = self.pictures.settings().drawer;
        let offered: Vec<&(String, String)> = match who.iter().find(|(id, _)| *id == set) {
            Some(one) => vec![one],
            None => who.iter().collect(),
        };
        let first = offered.first().ok_or("nobody can draw yet: the person can add a key for OpenAI or xAI, or choose a ComfyUI workflow")?;
        let choose = offered.len() > 1;
        let ask = ApprovalAsk {
            ask_id: Uuid::new_v4(),
            turn_id: ctx.turn_id,
            thread_id: ctx.thread_id,
            bot_id: ctx.bot_id.clone(),
            action_kind: format!("picture.make:{}", if choose { "ask" } else { &first.0 }),
            summary: if choose { "Make a picture: who should draw it?".into() } else { format!("Make a picture with {}", first.1) },
            detail: prompt.into(),
            choices: if choose { offered.iter().map(|(_, label)| label.clone()).collect() } else { vec![] },
        };
        match self.ask.ask(ask).await {
            ApprovalAnswer::Choice { text } if choose => {
                offered.iter().find(|(_, label)| *label == text).map(|(id, _)| id.clone()).ok_or_else(|| format!("No picture was made. The person answered: {text}"))
            }
            // A plain yes to "who?" takes the first on the list.
            answer if answer.allows() => Ok(first.0.clone()),
            ApprovalAnswer::Deny { reason: Some(why) } => Err(format!("The person said no: {why}")),
            _ => Err("The person said no. Don't ask again unless they bring it up.".into()),
        }
    }
}

#[async_trait]
impl ToolProviderPort for PictureTools {
    fn provider_id(&self) -> &str {
        "picture-maker"
    }

    async fn tools(&self, _ctx: &ToolContext) -> Vec<ToolDef> {
        if !self.pictures.settings().bots || self.pictures.who().is_empty() {
            return vec![];
        }
        vec![ToolDef {
            name: "picture_make".into(),
            description: "Make a picture, when one would help or the person asks for one. Give a full description of it. The person approves it and says who draws it; then it's shown in the chat. If you have comfy_run, make realistic pictures with that instead.".into(),
            parameters: json!({ "type": "object", "properties": { "prompt": { "type": "string" } }, "required": ["prompt"] }),
        }]
    }

    async fn call(&self, ctx: &ToolContext, tool: &str, args: &Value) -> ToolOutput {
        let work = async {
            let prompt = args["prompt"].as_str().map(str::trim).filter(|p| !p.is_empty()).ok_or("what should the picture show?")?;
            if tool != "picture_make" || !self.pictures.settings().bots {
                return Err("you can't make pictures".to_string());
            }
            let by = self.chosen(ctx, prompt).await?;
            let (_, work) = self.pictures.start(&ctx.bot_id, ctx.thread_id, prompt, Some(&by))?;
            let p = work.await.map_err(|_| "the drawing broke off")?;
            let id = p.asset_id.ok_or_else(|| format!("{} couldn't draw it: {}", p.label, p.problem.unwrap_or_default()))?;
            Ok(ToolOutput { ok: true, text: format!("The picture is in the chat, drawn by {}.", p.label), assets: vec![id] })
        };
        work.await.unwrap_or_else(ToolOutput::failed)
    }
}
