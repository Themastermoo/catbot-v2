//! Projects and hand-offs, over `project-hub` and `agent-team`.

use std::sync::Arc;

use async_trait::async_trait;
use project_port::ProjectWorkspacePort;
use serde_json::{Value, json};
use team_port::{AgentEnvelope, TeamBusPort};
use turn_port::{ToolContext, ToolDef, ToolOutput, ToolProviderPort};
use uuid::Uuid;

use super::def;
use crate::bot_access::BotAccess;

pub struct WorkTools {
    pub access: Arc<BotAccess>,
    pub team: Arc<dyn TeamBusPort>,
}

#[async_trait]
impl ToolProviderPort for WorkTools {
    fn provider_id(&self) -> &str {
        "projects-and-team"
    }

    async fn tools(&self, _ctx: &ToolContext) -> Vec<ToolDef> {
        let word = json!({ "type": "string" });
        vec![
            def("project_list", "Your projects, with their ids and folders.", json!({}), &[]),
            def("project_add_task", "Add a task to one of your projects.", json!({ "project_id": word, "title": word }), &["project_id", "title"]),
            def("team_delegate", "Give another bot a piece of work.", json!({ "to_bot": word, "goal": word }), &["to_bot", "goal"]),
        ]
    }

    async fn call(&self, ctx: &ToolContext, tool: &str, args: &Value) -> ToolOutput {
        let word = |key: &str| args[key].as_str().unwrap_or_default().trim().to_string();
        let Ok(bot) = self.access.hub.get_bot(&ctx.bot_id) else { return ToolOutput::failed("no such bot") };
        let teams: Vec<String> = bot.team_id.clone().into_iter().collect();
        let mut projects = self.access.projects.list_projects().unwrap_or_default();
        projects.retain(|p| p.has_bot_access(&bot.bot_id, &teams));
        match tool {
            "project_list" if projects.is_empty() => ToolOutput::ok("You have no projects."),
            "project_list" => ToolOutput::ok(
                projects.iter().map(|p| format!("- {} (id {}) in {}", p.name, p.project_id, p.root_path.display())).collect::<Vec<_>>().join("\n"),
            ),
            "project_add_task" => {
                let Some(project) = projects.iter().find(|p| p.project_id.to_string() == word("project_id")) else {
                    return ToolOutput::failed("That is not one of your projects. Look with project_list.");
                };
                if word("title").is_empty() {
                    return ToolOutput::failed("The task needs a title.");
                }
                match self.access.projects.create_task(project.project_id, word("title"), Some(bot.bot_id)) {
                    Ok(task) => ToolOutput::ok(format!("Added \"{}\" to {}.", task.title, project.name)),
                    Err(e) => ToolOutput::failed(e.to_string()),
                }
            }
            "team_delegate" => {
                let to_bot = word("to_bot").trim_start_matches('@').to_string();
                if self.access.hub.get_bot(&to_bot).is_err() {
                    return ToolOutput::failed(format!("There is no bot called {to_bot}."));
                }
                let work = AgentEnvelope::Delegate {
                    task_id: Uuid::new_v4(),
                    from_bot: bot.bot_id,
                    to_bot: to_bot.clone(),
                    goal: word("goal"),
                    context_slice: json!({ "source": "chat-hub", "thread_id": ctx.thread_id }),
                    max_steps: Some(4),
                };
                match self.team.dispatch(work) {
                    Ok(()) => ToolOutput::ok(format!("Given to @{to_bot}.")),
                    Err(e) => ToolOutput::failed(e.to_string()),
                }
            }
            other => ToolOutput::failed(format!("There's no tool called {other}.")),
        }
    }
}
