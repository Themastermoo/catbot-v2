//! Projects, over `project-hub`.

use std::sync::Arc;

use async_trait::async_trait;
use project_port::ProjectWorkspacePort;
use serde_json::{Value, json};
use turn_port::{ToolContext, ToolDef, ToolOutput, ToolProviderPort};

use super::def;
use crate::bot_access::BotAccess;

pub struct WorkTools {
    pub access: Arc<BotAccess>,
}

#[async_trait]
impl ToolProviderPort for WorkTools {
    fn provider_id(&self) -> &str {
        "projects"
    }

    async fn tools(&self, _ctx: &ToolContext) -> Vec<ToolDef> {
        let word = json!({ "type": "string" });
        vec![
            def("project_list", "Your projects, with their ids and folders.", json!({}), &[]),
            def("project_add_task", "Add a task to one of your projects.", json!({ "project_id": word, "title": word }), &["project_id", "title"]),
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
            other => ToolOutput::failed(format!("There's no tool called {other}.")),
        }
    }
}
