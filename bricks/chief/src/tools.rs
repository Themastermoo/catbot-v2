//! The Chief's own tools. Other bots do not get them.

use async_trait::async_trait;
use crew_port::short;
use serde_json::{Value, json};
use turn_port::{ToolContext, ToolDef, ToolOutput, ToolProviderPort};

use crate::Chief;

impl Chief {
    /// What the Chief is told on top of its instructions, in every turn. Empty for other bots.
    pub fn note(&self, bot_id: &str) -> String {
        if self.who().is_none_or(|c| c.id != bot_id) {
            return String::new();
        }
        format!(
            "You are the person's Chief of Staff, their one point of contact for the team of bots. Do the work yourself when it is yours. When a teammate is better placed, delegate it, check what comes back, and never say that a teammate did something before its report is here. Then give the person one clear answer.\n\n{}",
            self.team()
        )
    }

    fn team(&self) -> String {
        let teams = self.inner.links.crew.teams().unwrap_or_default();
        let bots = self.inner.links.crew.bots();
        let lines: Vec<String> = bots
            .iter()
            .filter(|b| !b.is_chief)
            .map(|b| {
                let team = teams.iter().find(|t| t.members.contains(&b.id)).map(|t| format!(", team {}", t.name)).unwrap_or_default();
                let set = self.inner.admin.settings(&b.id);
                let how = set.map(|s| format!(" (on {}, approval {}{team}{})", s.engine_id, s.approval_mode, if s.archived { ", archived" } else { "" })).unwrap_or_default();
                format!("- {}{how}: {}", b.name, if b.about.is_empty() { "no instructions yet".into() } else { short(&b.about, 160) })
            })
            .collect();
        format!("The team:\n{}", if lines.is_empty() { "- no other bots yet".into() } else { lines.join("\n") })
    }
}

#[async_trait]
impl ToolProviderPort for Chief {
    fn provider_id(&self) -> &str {
        "chief"
    }

    async fn tools(&self, ctx: &ToolContext) -> Vec<ToolDef> {
        if self.who().is_none_or(|c| c.id != ctx.bot_id) {
            return Vec::new();
        }
        vec![
            ToolDef {
                name: "team_overview".into(),
                description: "You are the Chief of Staff. The team: each bot, its AI, approval level, team and what it is for.".into(),
                parameters: json!({ "type": "object", "properties": {} }),
            },
            ToolDef {
                name: "propose_team_change".into(),
                description: "Propose one change to the team. The person sees exactly what would change and decides; it is done only after a yes. You cannot raise an approval level, or change your own.".into(),
                parameters: json!({
                    "type": "object",
                    "properties": {
                        "action": { "type": "string", "enum": ["create_bot", "change_bot", "move_bot", "archive_bot", "restore_bot", "delete_bot", "delete_team"] },
                        "bot": { "type": "string", "description": "Its name now. For all bot actions except create_bot." },
                        "name": { "type": "string" },
                        "title": { "type": "string" },
                        "instructions": { "type": "string" },
                        "ai": { "type": "string", "description": "An AI's id, such as claude or ollama." },
                        "model": { "type": "string" },
                        "approval": { "type": "string", "enum": ["plan", "default", "acceptEdits", "bypassPermissions"], "description": "The same as now, or lower." },
                        "team": { "type": "string", "description": "For move_bot: a team's name, or none. For delete_team: the team's name or id." },
                    },
                    "required": ["action"],
                }),
            },
        ]
    }

    async fn call(&self, ctx: &ToolContext, tool: &str, args: &Value) -> ToolOutput {
        if self.who().is_none_or(|c| c.id != ctx.bot_id) {
            return ToolOutput::failed("Only the Chief of Staff has this tool.");
        }
        let result = match tool {
            "team_overview" => Ok(self.team()),
            "propose_team_change" if ctx.approval_mode == "plan" => Err("You are in plan mode: put the change in your plan.".into()),
            "propose_team_change" => self.propose(ctx, args).await,
            _ => Err(format!("There is no tool {tool}.")),
        };
        match result {
            Ok(text) => ToolOutput::ok(text),
            Err(why) => ToolOutput::failed(why),
        }
    }
}
