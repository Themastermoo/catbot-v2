//! What bots can do with the board.

use async_trait::async_trait;
use crew_port::short;
use serde_json::{Value, json};
use turn_port::{ToolContext, ToolDef, ToolOutput, ToolProviderPort};
use uuid::Uuid;

use crate::{Settled, State, Task, TaskBoard};

/// Open tasks that one bot may have added.
const OPEN_BY_BOT: usize = 20;
/// Tasks that led to tasks. More is a loop.
const DEPTH_MAX: u32 = 3;

#[async_trait]
impl ToolProviderPort for TaskBoard {
    fn provider_id(&self) -> &str {
        "task-board"
    }

    async fn tools(&self, ctx: &ToolContext) -> Vec<ToolDef> {
        let mut out = vec![
            ToolDef {
                name: "task_list".into(),
                description: "The task board: open tasks, whose they are, how they stand, and the last ones done.".into(),
                parameters: json!({ "type": "object", "properties": {} }),
            },
            ToolDef {
                name: "task_add".into(),
                description: "Put a task on the board. A task for a bot starts by itself when that bot is free, in a chat of its own. Without a bot it is for the person.".into(),
                parameters: json!({
                    "type": "object",
                    "properties": {
                        "title": { "type": "string" },
                        "notes": { "type": "string", "description": "What to do and what done looks like, complete on its own." },
                        "bot": { "type": "string", "description": "A bot's name." },
                        "after": { "type": "array", "items": { "type": "string" }, "description": "Titles of tasks to finish first." },
                    },
                    "required": ["title"],
                }),
            },
        ];
        if self.here(ctx).is_some() {
            out.push(ToolDef {
                name: "task_update".into(),
                description: "Settle the task of this chat: \"done\" with what it came to, \"failed\" with why, or \"ask\" with a question for the person.".into(),
                parameters: json!({
                    "type": "object",
                    "properties": { "state": { "type": "string", "enum": ["done", "failed", "ask"] }, "text": { "type": "string" } },
                    "required": ["state", "text"],
                }),
            });
        }
        out
    }

    async fn call(&self, ctx: &ToolContext, tool: &str, args: &Value) -> ToolOutput {
        let result = match tool {
            "task_list" => Ok(self.listed()),
            "task_add" if ctx.approval_mode == "plan" => Err("You are in plan mode: put the task in your plan.".into()),
            "task_add" => self.add_for(ctx, args),
            "task_update" => self.settle(ctx, args),
            _ => Err(format!("There is no tool {tool}.")),
        };
        match result {
            Ok(text) => ToolOutput::ok(text),
            Err(why) => ToolOutput::failed(why),
        }
    }
}

impl TaskBoard {
    /// The open task whose chat this is.
    fn here(&self, ctx: &ToolContext) -> Option<Task> {
        self.list().into_iter().find(|t| {
            t.thread_id.is_some() && t.thread_id == ctx.thread_id && t.bot_id.as_ref() == Some(&ctx.bot_id) && matches!(t.state, State::Working | State::Asking)
        })
    }

    fn listed(&self) -> String {
        let tasks = self.list();
        let shown = |t: &Task| {
            let bot = t.bot_id.as_deref().map(|b| self.inner.links.crew.name_of(b)).unwrap_or_else(|| "the person".into());
            json!({ "title": t.title, "for": bot, "state": t.state, "result": t.result.as_deref().map(|r| short(r, 200)) })
        };
        let open: Vec<Value> = tasks.iter().filter(|t| !t.state.ended()).map(shown).collect();
        let ended: Vec<Value> = tasks.iter().rev().filter(|t| t.state.ended()).take(10).map(shown).collect();
        json!({ "open": open, "ended": ended }).to_string()
    }

    fn add_for(&self, ctx: &ToolContext, args: &Value) -> Result<String, String> {
        let depth = self.here(ctx).map_or(0, |t| t.depth + 1);
        if depth > DEPTH_MAX {
            return Err("Tasks that add tasks go only 3 deep. Do the rest in this one.".into());
        }
        if self.list().iter().filter(|t| t.by == ctx.bot_id && !t.state.ended()).count() >= OPEN_BY_BOT {
            return Err(format!("{OPEN_BY_BOT} open tasks of yours is the most. Wait until some are done."));
        }
        let mut body = json!({ "title": args["title"], "notes": args["notes"], "after": args["after"] });
        if let Some(name) = args["bot"].as_str().filter(|n| !n.trim().is_empty()) {
            let bot = self.inner.links.crew.find(name).ok_or_else(|| format!("There is no bot called {name}."))?;
            body["bot_id"] = json!(bot.id);
        }
        let t = self.add(&body, &ctx.bot_id, depth)?;
        let whose = t.bot_id.as_deref().map(|b| self.inner.links.crew.name_of(b)).unwrap_or_else(|| "the person".into());
        if let Some(thread) = ctx.thread_id {
            let me = self.inner.links.crew.name_of(&ctx.bot_id);
            self.inner.links.desk.note(thread, &format!("{me} put \"{}\" on the task board for {whose}.", t.title), &json!({ "task_id": t.id }));
        }
        Ok(format!("On the board for {whose}, id {}.", t.id))
    }

    fn settle(&self, ctx: &ToolContext, args: &Value) -> Result<String, String> {
        let thread: Uuid = self.here(ctx).and_then(|t| t.thread_id).ok_or("No task of yours is open in this chat.")?;
        let text = args["text"].as_str().map(str::trim).filter(|t| !t.is_empty()).ok_or("Say what came of it in \"text\".")?.to_string();
        let settled = match args["state"].as_str() {
            Some("done") => Settled::Done(text),
            Some("failed") => Settled::Failed(text),
            Some("ask") => Settled::Ask(text),
            _ => return Err("The state is done, failed or ask.".into()),
        };
        self.inner.settled.lock().unwrap().insert(thread, settled);
        Ok("Kept. It counts when your turn ends, so end it now.".into())
    }
}
