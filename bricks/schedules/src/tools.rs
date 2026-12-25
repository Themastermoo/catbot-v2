//! A bot sets up its own schedules at once, as in V1. The chat gets a line that says so. A bot sees
//! and changes only its own.

use async_trait::async_trait;
use chrono::Utc;
use serde_json::{Value, json};
use turn_port::{ToolContext, ToolDef, ToolOutput, ToolProviderPort};
use uuid::Uuid;

use crate::{Schedule, Schedules, home_zone};

const WHEN_HELP: &str = "One of: {\"kind\":\"once\",\"at\":\"2026-11-18T09:00\"}; {\"kind\":\"daily\",\"time\":\"09:00\"}; {\"kind\":\"weekly\",\"time\":\"09:00\",\"days\":[\"mon\",\"fri\"]}; {\"kind\":\"every\",\"minutes\":60} (5 or more; optional \"days\", \"from\":\"09:00\", \"to\":\"17:00\"); {\"kind\":\"cron\",\"expr\":\"0 9 * * 1-5\"}.";

#[async_trait]
impl ToolProviderPort for Schedules {
    fn provider_id(&self) -> &str {
        "schedules"
    }

    async fn tools(&self, _ctx: &ToolContext) -> Vec<ToolDef> {
        vec![
            ToolDef {
                name: "schedules".into(),
                description: "Your schedules: what each one does, when it runs next and how its last run went. Also the time now and the person's time zone.".into(),
                parameters: json!({ "type": "object", "properties": {} }),
            },
            ToolDef {
                name: "schedule".into(),
                description: format!("Set up or change a schedule of yours. When it is due you get its instructions in a chat of its own, which keeps what you did before. Write instructions that make sense on their own. It takes effect at once and the person sees it. when: {WHEN_HELP}"),
                parameters: json!({
                    "type": "object",
                    "properties": {
                        "action": { "type": "string", "enum": ["create", "update", "pause", "resume", "run_now", "delete"] },
                        "id": { "type": "string", "description": "For all but create." },
                        "name": { "type": "string", "description": "A few words." },
                        "instructions": { "type": "string", "description": "What to do each time." },
                        "when": { "type": "object" },
                        "time_zone": { "type": "string", "description": "Such as America/Chicago. Leave out for the person's own." },
                    },
                    "required": ["action"],
                }),
            },
        ]
    }

    async fn call(&self, ctx: &ToolContext, tool: &str, args: &Value) -> ToolOutput {
        let result = match tool {
            "schedules" => {
                let mine: Vec<Value> = self.list().iter().filter(|s| s.bot_id == ctx.bot_id).map(|s| self.shown(s)).collect();
                Ok(json!({ "now": Utc::now().to_rfc3339(), "time_zone": home_zone(), "schedules": mine }).to_string())
            }
            "schedule" if ctx.approval_mode == "plan" => Err("You are in plan mode: put the schedule in your plan.".into()),
            "schedule" => self.act(ctx, args),
            _ => Err(format!("There is no tool {tool}.")),
        };
        match result {
            Ok(text) => ToolOutput::ok(text),
            Err(why) => ToolOutput::failed(why),
        }
    }
}

impl Schedules {
    fn act(&self, ctx: &ToolContext, args: &Value) -> Result<String, String> {
        let now = Utc::now();
        let action = args["action"].as_str().unwrap_or_default();
        let mut body = json!({});
        for (from, to) in [("name", "name"), ("instructions", "prompt"), ("when", "when"), ("time_zone", "time_zone")] {
            if !args[from].is_null() {
                body[to] = args[from].clone();
            }
        }
        let mine = || -> Result<Schedule, String> {
            args["id"]
                .as_str()
                .and_then(|s| Uuid::parse_str(s).ok())
                .and_then(|id| self.get(id))
                .filter(|s| s.bot_id == ctx.bot_id)
                .ok_or_else(|| "You have no schedule with that id. The tool \"schedules\" lists yours.".into())
        };
        let next = |s: &Schedule| s.next_at.clone().unwrap_or_else(|| "none".into());
        let (said, s, answer) = match action {
            "create" => {
                body["bot_id"] = json!(ctx.bot_id);
                let s = self.create(&body, &ctx.bot_id, now)?;
                let answer = format!("Set up \"{}\", id {}. Next run (UTC): {}.", s.name, s.id, next(&s));
                ("set up a schedule", s, answer)
            }
            "update" => {
                let s = self.update(mine()?.id, &body, now)?;
                let answer = format!("Changed \"{}\". Next run (UTC): {}.", s.name, next(&s));
                ("changed a schedule", s, answer)
            }
            "pause" | "resume" => {
                let s = self.update(mine()?.id, &json!({ "enabled": action == "resume" }), now)?;
                let answer = format!("\"{}\" is {}.", s.name, if s.enabled { "on" } else { "paused" });
                (if s.enabled { "turned a schedule on" } else { "paused a schedule" }, s, answer)
            }
            "run_now" => {
                let s = mine()?;
                // A run that starts itself again would never end.
                if ctx.thread_id.is_some() && self.inner.jobs.chat_of(s.id) == ctx.thread_id {
                    return Err("This is that schedule's own chat. It cannot start itself.".into());
                }
                self.run_now(s.id)?;
                return Ok(format!("\"{}\" runs now, in its own chat.", s.name));
            }
            "delete" => {
                let s = mine()?;
                self.delete(s.id);
                let answer = format!("Deleted \"{}\". Its chat stays.", s.name);
                ("deleted a schedule", s, answer)
            }
            other => return Err(format!("There is no action \"{other}\".")),
        };
        if let Some(thread) = ctx.thread_id {
            let name = self.inner.links.crew.name_of(&ctx.bot_id);
            let detail = json!({ "schedule_id": s.id, "action": action });
            self.inner.links.desk.note(thread, &format!("{name} {said}: {}.", s.name), &detail);
        }
        Ok(answer)
    }
}
