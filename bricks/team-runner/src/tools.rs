//! The tools that let a bot work with its teammates (`bot.tools/v1`).

use async_trait::async_trait;
use crew_port::short;
use serde_json::{Value, json};
use team_port::{HandoffChange, HandoffState};
use turn_port::{ToolContext, ToolDef, ToolOutput, ToolProviderPort};
use uuid::Uuid;

use crate::{Asker, TeamRunner};

fn tool(name: &str, description: String, properties: Value, required: &[&str]) -> ToolDef {
    ToolDef {
        name: name.into(),
        description,
        parameters: json!({ "type": "object", "properties": properties, "required": required }),
    }
}

#[async_trait]
impl ToolProviderPort for TeamRunner {
    fn provider_id(&self) -> &str {
        "team-runner"
    }

    async fn tools(&self, ctx: &ToolContext) -> Vec<ToolDef> {
        let inner = &self.inner;
        let others: Vec<String> = inner
            .links
            .crew
            .bots()
            .into_iter()
            .filter(|b| b.id != ctx.bot_id && !b.archived)
            .map(|b| if b.about.is_empty() { b.name } else { format!("{} ({})", b.name, short(&b.about, 90)) })
            .collect();
        let mut out = Vec::new();
        if !others.is_empty() {
            let who = others.join("; ");
            out.push(tool(
                "delegate",
                format!("Hand work to another bot. It works in a chat of its own, and its report comes to you here as a message; you go on with it then. So end your turn after this. Only when that bot is better placed than you. The bots: {who}."),
                json!({
                    "bot": { "type": "string", "description": "Its name." },
                    "goal": { "type": "string", "description": "What to do and what done looks like, complete on its own: the bot does not see this chat." },
                    "context": { "type": "string", "description": "Facts, files and decisions it needs." },
                    "follow_up_to": { "type": "string", "description": "The id of an earlier hand-off to the same bot, to go on in that chat." },
                }),
                &["bot", "goal"],
            ));
            out.push(tool(
                "consult",
                format!("Ask another bot a short question and wait for its answer. The bots: {who}."),
                json!({ "bot": { "type": "string", "description": "Its name." }, "question": { "type": "string" } }),
                &["bot", "question"],
            ));
            out.push(tool(
                "handoffs",
                "Your hand-offs: what you asked other bots for, and how each one stands.".into(),
                json!({}),
                &[],
            ));
        }
        if inner.store.by_turn(ctx.turn_id).is_some() {
            out.push(tool(
                "report",
                "Give the report on the work that was handed to you, when it should differ from your reply. It goes back when this turn ends.".into(),
                json!({ "text": { "type": "string", "description": "What you did, what came of it, and what is still open." } }),
                &["text"],
            ));
        }
        out
    }

    async fn call(&self, ctx: &ToolContext, tool: &str, args: &Value) -> ToolOutput {
        let asker = Asker { bot_id: ctx.bot_id.clone(), thread_id: ctx.thread_id, turn_id: ctx.turn_id };
        let word = |key: &str| args[key].as_str().unwrap_or_default().trim().to_string();
        // Plan mode changes nothing, and work for another bot is a change.
        if tool == "delegate" && ctx.approval_mode == "plan" {
            return ToolOutput::failed("You are in plan mode: put the hand-off in your plan.");
        }
        let result = match tool {
            "delegate" => {
                let follow = Uuid::parse_str(&word("follow_up_to")).ok();
                self.delegate(&asker, &word("bot"), &word("goal"), args["context"].clone(), follow).map(|h| {
                    let name = self.inner.links.crew.name_of(&h.to_bot);
                    let how = if h.state == HandoffState::Queued { "It is in the queue" } else { "It works on it now" };
                    format!("Handed to {name} (hand-off {}). {how}. The report comes to this chat as a message: end your turn.", h.task_id)
                })
            }
            "consult" => self.consult(&asker, &word("bot"), &word("question")).await,
            "handoffs" => {
                let mine: Vec<Value> = self
                    .list(200)
                    .iter()
                    .filter(|h| h.from_bot == ctx.bot_id)
                    .take(20)
                    .map(|h| json!({ "id": h.task_id, "bot": self.inner.links.crew.name_of(&h.to_bot), "goal": short(&h.goal, 160), "state": h.state, "error": h.error }))
                    .collect();
                Ok(if mine.is_empty() { "None yet.".into() } else { json!(mine).to_string() })
            }
            "report" => {
                let text = word("text");
                match self.inner.store.by_turn(ctx.turn_id) {
                    None => Err("Nothing was handed to you here.".into()),
                    Some(_) if text.is_empty() => Err("Say what came of it.".into()),
                    Some(h) => {
                        self.inner.set(h.task_id, HandoffChange { report: Some(text), ..HandoffChange::default() });
                        Ok("Kept. It goes back when your turn ends.".into())
                    }
                }
            }
            _ => Err(format!("There is no tool {tool}.")),
        };
        match result {
            Ok(text) => ToolOutput::ok(text),
            Err(why) => ToolOutput::failed(why),
        }
    }
}
