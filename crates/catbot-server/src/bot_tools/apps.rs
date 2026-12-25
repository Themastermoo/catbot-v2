//! Connected apps, skills, pages and email drafts, over `app-connectors` and `skills-runner`. The
//! same tools as before; a brick that gives its own replaces this file.

use std::sync::Arc;

use app_connectors::{McpTransport, SqliteAppConnectors};
use async_trait::async_trait;
use serde::Serialize;
use serde_json::{Value, json};
use skills_runner::SqliteSkillsRunner;
use turn_port::{ApprovalAskPort, ToolContext, ToolDef, ToolOutput, ToolProviderPort};

use super::{ask, def};

pub struct AppTools {
    pub apps: Arc<SqliteAppConnectors>,
    pub skills: Arc<SqliteSkillsRunner>,
    pub asks: Arc<dyn ApprovalAskPort>,
    pub http: reqwest::Client,
}

fn shown<T: Serialize, E: std::fmt::Display>(result: Result<T, E>) -> ToolOutput {
    match result {
        Ok(value) => ToolOutput::ok(serde_json::to_string(&value).unwrap_or_default()),
        Err(e) => ToolOutput::failed(e.to_string()),
    }
}

impl AppTools {
    async fn mcp_call(&self, ctx: &ToolContext, args: &Value) -> ToolOutput {
        let (id, tool) = (args["server_id"].as_str().unwrap_or_default(), args["tool_name"].as_str().unwrap_or_default());
        let Some(server) = self.apps.list_mcp_servers().unwrap_or_default().into_iter().find(|s| s.server_id == id) else {
            return ToolOutput::failed(format!("There is no connected app called {id}."));
        };
        if !matches!(server.transport, McpTransport::Http) {
            return ToolOutput::failed("This connected app can't be used from here yet.");
        }
        let given = if args["arguments"].is_object() { args["arguments"].clone() } else { json!({}) };
        let detail = format!("{tool} {given}");
        if let Err(why) = ask(&self.asks, ctx, format!("mcp:{id}:{tool}"), format!("Use {tool} of {id}"), detail).await {
            return ToolOutput::failed(why);
        }
        let mut request = self.http.post(&server.target).json(&json!({
            "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": tool, "arguments": given }
        }));
        if let Some(token) = server.env_vars.first().and_then(|name| std::env::var(name).ok()).filter(|t| !t.trim().is_empty()) {
            request = request.bearer_auth(token);
        }
        match request.timeout(std::time::Duration::from_secs(120)).send().await {
            Ok(answer) => {
                let ok = answer.status().is_success();
                let text: String = answer.text().await.unwrap_or_default().chars().take(8_000).collect();
                ToolOutput { ok, text, assets: Vec::new() }
            }
            Err(e) => ToolOutput::failed(format!("The connected app did not answer: {}", e.without_url())),
        }
    }
}

#[async_trait]
impl ToolProviderPort for AppTools {
    fn provider_id(&self) -> &str {
        "apps-skills-pages"
    }

    async fn tools(&self, _ctx: &ToolContext) -> Vec<ToolDef> {
        let word = json!({ "type": "string" });
        vec![
            def("mcp_list_servers", "The connected apps.", json!({}), &[]),
            def("mcp_call", "Use a tool of a connected app.", json!({ "server_id": word, "tool_name": word, "arguments": { "type": "object" } }), &["server_id", "tool_name"]),
            def("skill_list", "The skills Catbot keeps.", json!({}), &[]),
            def("page_publish", "Publish a page, game or small app for the person to open in the Stage panel. The page runs in a sandbox, so it must be one HTML document with everything inside it.",
                json!({ "slug": { "type": "string", "description": "Lowercase words with dashes, such as neon-breakout." }, "title": word, "html": word }), &["slug", "title", "html"]),
            def("email_draft", "Write an email draft. It is sent only when the person says so.",
                json!({ "account_id": word, "to": word, "subject": word, "body": word }), &["account_id", "to", "subject", "body"]),
        ]
    }

    async fn call(&self, ctx: &ToolContext, tool: &str, args: &Value) -> ToolOutput {
        let word = |key: &str| args[key].as_str().unwrap_or_default().to_string();
        match tool {
            // Names only: a server's settings can name where its key is.
            "mcp_list_servers" => match self.apps.list_mcp_servers() {
                Ok(list) => ToolOutput::ok(list.iter().map(|s| format!("- {}", s.server_id)).collect::<Vec<_>>().join("\n")),
                Err(e) => ToolOutput::failed(e.to_string()),
            },
            "mcp_call" => self.mcp_call(ctx, args).await,
            "skill_list" => shown(self.skills.list_skills()),
            "page_publish" | "email_draft" if ctx.approval_mode == "plan" => ToolOutput::failed("This bot is in plan mode: it may look, but change nothing."),
            "page_publish" => shown(self.apps.publish_page(word("slug"), word("title"), ctx.bot_id.clone(), word("html"))),
            "email_draft" => shown(self.apps.create_email_draft(word("account_id"), ctx.bot_id.clone(), word("to"), word("subject"), word("body"))),
            other => ToolOutput::failed(format!("There's no tool called {other}.")),
        }
    }
}
