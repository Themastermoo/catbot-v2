//! A bot sets up its own triggers at once, as in V1. The chat gets a line that says so.

use async_trait::async_trait;
use serde_json::{Value, json};
use turn_port::{ToolContext, ToolDef, ToolOutput, ToolProviderPort};
use uuid::Uuid;

use crate::{Trigger, TriggerKind, Triggers};

const MOST_PER_BOT: usize = 50;

#[async_trait]
impl ToolProviderPort for Triggers {
    fn provider_id(&self) -> &str {
        "triggers"
    }

    async fn tools(&self, _ctx: &ToolContext) -> Vec<ToolDef> {
        vec![
            ToolDef {
                name: "triggers".into(),
                description: "Your triggers (\"when something happens, you do something\") and how their last runs went.".into(),
                parameters: json!({ "type": "object", "properties": {} }),
            },
            ToolDef {
                name: "trigger".into(),
                description: "Set up or change a trigger of yours. When it starts, you get its instructions in a chat of its own, with what came. For set times use the tool \"schedule\". A webhook starts when another app calls its address: you never see the address; the person copies it from the Triggers page.".into(),
                parameters: json!({
                    "type": "object",
                    "properties": {
                        "action": { "type": "string", "enum": ["create", "update", "pause", "resume", "delete"] },
                        "id": { "type": "string", "description": "For all but create." },
                        "kind": { "type": "string", "enum": ["webhook", "email", "app"] },
                        "name": { "type": "string" },
                        "instructions": { "type": "string", "description": "What to do each time." },
                        "filter": { "type": "object", "description": "email: from, subject, folder. app: app and event." },
                    },
                    "required": ["action"],
                }),
            },
        ]
    }

    async fn call(&self, ctx: &ToolContext, tool: &str, args: &Value) -> ToolOutput {
        let result = match tool {
            "triggers" => {
                let mine: Vec<Value> = self.list().iter().filter(|t| t.bot_id == ctx.bot_id).map(|t| self.for_bot(t)).collect();
                Ok(json!(mine).to_string())
            }
            "trigger" if ctx.approval_mode == "plan" => Err("You are in plan mode: put the trigger in your plan.".into()),
            "trigger" => self.act(ctx, args),
            _ => Err(format!("There is no tool {tool}.")),
        };
        match result {
            Ok(text) => ToolOutput::ok(text),
            Err(why) => ToolOutput::failed(why),
        }
    }
}

impl Triggers {
    /// Nothing of a webhook's address.
    fn for_bot(&self, t: &Trigger) -> Value {
        let mut out = self.shown(t);
        out.as_object_mut().map(|o| o.remove("key_last4"));
        out
    }

    fn act(&self, ctx: &ToolContext, args: &Value) -> Result<String, String> {
        let mine: Vec<Trigger> = self.list().into_iter().filter(|t| t.bot_id == ctx.bot_id).collect();
        let one = || {
            let id = args["id"].as_str().and_then(|s| Uuid::parse_str(s).ok());
            mine.iter().find(|t| Some(t.id) == id).ok_or_else(|| "You have no trigger with that id. The tool \"triggers\" lists yours.".to_string())
        };
        let mut body = json!({});
        for (from, to) in [("name", "name"), ("instructions", "prompt"), ("filter", "filter")] {
            if !args[from].is_null() {
                body[to] = args[from].clone();
            }
        }
        let (said, name, answer) = match args["action"].as_str().unwrap_or_default() {
            "create" => {
                if mine.len() >= MOST_PER_BOT {
                    return Err(format!("{MOST_PER_BOT} triggers is the most for one bot. Delete one first."));
                }
                body["bot_id"] = json!(ctx.bot_id);
                body["kind"] = args["kind"].clone();
                if !matches!(args["kind"].as_str(), Some("webhook" | "email" | "app")) {
                    return Err("Say its kind: webhook, email or app.".into());
                }
                // The key is dropped here: the person makes an address on the page.
                let (t, _) = self.create(&body, &ctx.bot_id)?;
                let more = if t.kind == TriggerKind::Webhook { " The person gets its address with \"New address\" on the Triggers page." } else { "" };
                ("set up a trigger", t.name.clone(), format!("Set up \"{}\", id {}.{more}", t.name, t.id))
            }
            "update" => {
                let t = self.update(one()?.id, &body)?;
                ("changed a trigger", t.name.clone(), format!("Changed \"{}\".", t.name))
            }
            action @ ("pause" | "resume") => {
                let t = self.update(one()?.id, &json!({ "enabled": action == "resume" }))?;
                (if t.enabled { "turned a trigger on" } else { "paused a trigger" }, t.name.clone(), format!("\"{}\" is {}.", t.name, if t.enabled { "on" } else { "paused" }))
            }
            "delete" => {
                let t = one()?;
                self.delete(t.id);
                ("deleted a trigger", t.name.clone(), format!("Deleted \"{}\". Its chat stays.", t.name))
            }
            other => return Err(format!("There is no action \"{other}\".")),
        };
        if let Some(thread) = ctx.thread_id {
            let who = self.inner.links.crew.name_of(&ctx.bot_id);
            self.inner.links.desk.note(thread, &format!("{who} {said}: {name}."), &json!({ "trigger": true }));
        }
        Ok(answer)
    }
}
