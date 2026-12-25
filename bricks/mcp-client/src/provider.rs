//! The bots' side: each app's tools under their own names, for the bots chosen for it.

use std::sync::Arc;
use std::time::Duration;

use approval_port::fence_untrusted;
use async_trait::async_trait;
use chrono::Utc;
use serde_json::{Value, json};
use turn_port::{ApprovalAnswer, ApprovalAsk, ApprovalAskPort, ToolContext, ToolDef, ToolOutput, ToolProviderPort};
use uuid::Uuid;

use crate::links::Links;
use crate::servers::{ServerRecord, Servers, ToolSpec};

/// What a bot is shown of a tool's answer.
const MOST_ANSWER: usize = 30_000;
const LIST_TIME: Duration = Duration::from_secs(60);
const CALL_TIME: Duration = Duration::from_secs(300);
/// How long a turn's start waits for a server that says its tools changed.
const REFRESH_TIME: Duration = Duration::from_secs(8);
/// How long after a failure an app is tried again by itself.
const TRY_AGAIN: chrono::Duration = chrono::Duration::minutes(5);

pub struct McpApps {
    pub servers: Arc<Servers>,
    links: Arc<Links>,
    ask: Arc<dyn ApprovalAskPort>,
}

/// A short name for tool names: "GitHub tools" becomes "github_tools".
pub(crate) fn slug(name: &str) -> String {
    let mut s = String::new();
    for c in name.to_lowercase().chars() {
        if c.is_ascii_alphanumeric() {
            s.push(c);
        } else if !s.ends_with('_') && !s.is_empty() {
            s.push('_');
        }
    }
    let s: String = s.trim_matches('_').chars().take(20).collect();
    if s.is_empty() { "app".into() } else { s }
}

/// The name a bot calls a tool by: `<app>__<tool>`, at most 56 characters (an account program adds
/// its own words in front, and 64 is the limit of most AIs), letters, digits, `_` and `-` only.
pub fn tool_name(app: &str, tool: &str) -> String {
    let clean: String = tool.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '_' }).collect();
    let full = format!("{}__{clean}", slug(app));
    if full.len() <= 56 {
        return full;
    }
    // Cut, with a short mark of the whole, so two long names stay apart.
    let mark = full.bytes().fold(0u32, |h, b| h.wrapping_mul(31).wrapping_add(u32::from(b)));
    format!("{}_{mark:08x}", &full[..47])
}

impl McpApps {
    pub fn new(servers: Arc<Servers>, ask: Arc<dyn ApprovalAskPort>) -> Self {
        Self { servers, links: Arc::default(), ask }
    }

    async fn list_tools(&self, s: &ServerRecord) -> Result<Vec<ToolSpec>, String> {
        let reach = self.servers.reach(s)?;
        let mut tools = Vec::new();
        let mut cursor: Option<String> = None;
        for _ in 0..20 {
            let params = cursor.as_ref().map(|c| json!({ "cursor": c })).unwrap_or_else(|| json!({}));
            let page = self.links.ask(&s.server_id, &reach, "tools/list", params, LIST_TIME, true).await.map_err(|e| e.to_string())?;
            for t in page["tools"].as_array().into_iter().flatten() {
                let Some(name) = t["name"].as_str().filter(|n| !n.is_empty()) else { continue };
                tools.push(ToolSpec {
                    name: name.into(),
                    description: t["description"].as_str().unwrap_or_default().chars().take(1000).collect(),
                    input_schema: if t["inputSchema"].is_object() { t["inputSchema"].clone() } else { json!({ "type": "object" }) },
                    read_only: t["annotations"]["readOnlyHint"] == true,
                });
            }
            cursor = page["nextCursor"].as_str().map(str::to_string);
            if cursor.is_none() {
                break;
            }
        }
        Ok(tools)
    }

    async fn refresh(&self, s: &ServerRecord) -> Result<(), String> {
        let found = self.list_tools(s).await;
        self.servers.note(&s.server_id, &found)
    }

    /// Starts an app afresh and asks what it offers. What went wrong is on the record, in words.
    pub async fn test(&self, id: &str) -> Result<ServerRecord, String> {
        let s = self.servers.get(id)?;
        self.links.close(id).await;
        self.refresh(&s).await?;
        self.servers.get(id)
    }

    /// Stops an app's command or session: it was changed, switched off or removed.
    pub async fn close(&self, id: &str) {
        self.links.close(id).await;
    }

    pub async fn close_all(&self) {
        self.links.close_all().await;
    }

    /// The bot's apps, asked again where their list of tools may be old.
    async fn of_bot(&self, bot_id: &str) -> Vec<ServerRecord> {
        for s in self.servers.of_bot(bot_id) {
            let due = match &s.problem {
                Some(_) => s.tested_at.is_none_or(|t| Utc::now() - t > TRY_AGAIN),
                None => s.tested_at.is_none() || self.links.take_tools_changed(&s.server_id).await,
            };
            if due {
                let _ = tokio::time::timeout(REFRESH_TIME, self.refresh(&s)).await;
            }
        }
        let mut mine = self.servers.of_bot(bot_id);
        mine.retain(|s| s.problem.is_none());
        mine
    }

    fn find(&self, bot_id: &str, name: &str) -> Option<(ServerRecord, ToolSpec)> {
        self.servers.of_bot(bot_id).into_iter().find_map(|s| {
            let tool = s.tools.iter().find(|t| tool_name(&s.name, &t.name) == name)?.clone();
            Some((s, tool))
        })
    }

    async fn run(&self, s: &ServerRecord, tool: &ToolSpec, args: &Value) -> Result<(String, bool), String> {
        let reach = self.servers.reach(s)?;
        let params = json!({ "name": tool.name, "arguments": args });
        let result = self.links.ask(&s.server_id, &reach, "tools/call", params, CALL_TIME, tool.read_only).await.map_err(|e| e.to_string())?;
        Ok(answer_text(&result))
    }
}

/// A tool's answer as text, and whether it says it failed.
fn answer_text(result: &Value) -> (String, bool) {
    let mut out = Vec::new();
    for item in result["content"].as_array().into_iter().flatten() {
        match item["type"].as_str() {
            Some("text") => out.push(item["text"].as_str().unwrap_or_default().to_string()),
            Some("resource") => out.push(item["resource"]["text"].as_str().map(str::to_string).unwrap_or_else(|| format!("(a resource: {})", item["resource"]["uri"].as_str().unwrap_or("?")))),
            Some("resource_link") => out.push(format!("(a link: {})", item["uri"].as_str().unwrap_or("?"))),
            Some(other) => out.push(format!("({other} left out)")),
            None => {}
        }
    }
    if out.is_empty() && !result["structuredContent"].is_null() {
        out.push(result["structuredContent"].to_string());
    }
    let mut text = out.join("\n");
    if text.chars().count() > MOST_ANSWER {
        text = text.chars().take(MOST_ANSWER).collect::<String>() + "\n(cut short)";
    }
    (text, result["isError"] == true)
}

#[async_trait]
impl ToolProviderPort for McpApps {
    fn provider_id(&self) -> &str {
        "mcp-client"
    }

    async fn tools(&self, ctx: &ToolContext) -> Vec<ToolDef> {
        let mut out: Vec<ToolDef> = Vec::new();
        for s in self.of_bot(&ctx.bot_id).await {
            for t in &s.tools {
                let name = tool_name(&s.name, &t.name);
                if out.iter().any(|d| d.name == name) {
                    continue;
                }
                let asks = if t.read_only { "" } else { " (The person approves each use of this tool first.)" };
                out.push(ToolDef { name, description: format!("[{}] {}{asks}", s.name, t.description), parameters: t.input_schema.clone() });
            }
        }
        out
    }

    async fn call(&self, ctx: &ToolContext, name: &str, args: &Value) -> ToolOutput {
        let Some((s, tool)) = self.find(&ctx.bot_id, name) else {
            return ToolOutput::failed(format!("there's no app tool {name} for you"));
        };
        let args = if args.is_object() { args.clone() } else { json!({}) };
        if !tool.read_only {
            let mut detail = format!("App: {}\nTool: {}\n", s.name, tool.name);
            if !tool.description.is_empty() {
                detail.push_str(&format!("What it says it does: {}\n", tool.description));
            }
            detail.push_str(&format!("\n{}", serde_json::to_string_pretty(&args).unwrap_or_default()));
            let answer = self
                .ask
                .ask(ApprovalAsk {
                    ask_id: Uuid::new_v4(),
                    turn_id: ctx.turn_id,
                    thread_id: ctx.thread_id,
                    bot_id: ctx.bot_id.clone(),
                    // "Always" covers this one tool, never the whole app.
                    action_kind: format!("app.call:{}:{}", s.server_id, tool.name),
                    summary: format!("Use {}: {}", s.name, tool.name),
                    detail,
                    choices: vec![],
                })
                .await;
            if !answer.allows() {
                return ToolOutput::failed(match answer {
                    ApprovalAnswer::Deny { reason: Some(why) } => format!("The person said no: {why}"),
                    _ => "The person said no. Don't ask again unless they bring it up.".into(),
                });
            }
            // The answer may have taken a while: what was approved must still be what runs.
            if self.find(&ctx.bot_id, name).is_none_or(|(now, t)| now.server_id != s.server_id || now.target != s.target || now.args != s.args || t != tool) {
                return ToolOutput::failed(format!("{} was changed or switched off meanwhile, so nothing was done", s.name));
            }
        }
        let source = format!("app: {}", s.name.replace(['"', '<', '>'], " "));
        match self.run(&s, &tool, &args).await {
            Ok((text, failed)) => ToolOutput { ok: !failed, text: fence_untrusted(&source, if text.is_empty() { "(it answered with nothing)" } else { &text }), assets: vec![] },
            // These words can come from the app too.
            Err(why) => ToolOutput::failed(fence_untrusted(&source, &why)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tool_names_are_safe_and_stay_apart() {
        assert_eq!(tool_name("GitHub (work)", "create_issue"), "github_work__create_issue");
        assert_eq!(tool_name("GitHub (work)", "get.thing/x"), "github_work__get_thing_x");
        let (a, b) = (tool_name("x", &"a".repeat(80)), tool_name("x", &format!("{}b", "a".repeat(79))));
        assert!(a.len() <= 56 && b.len() <= 56 && a != b);
    }

    #[test]
    fn answers_become_text() {
        let (text, failed) = answer_text(&json!({ "content": [{ "type": "text", "text": "hi" }, { "type": "image", "data": "x" }] }));
        assert_eq!((text.as_str(), failed), ("hi\n(image left out)", false));
        assert!(answer_text(&json!({ "content": [], "isError": true })).1);
    }
}
