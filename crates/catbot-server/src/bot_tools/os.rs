//! The desktop tools of `os-bridge`.

use std::sync::Arc;

use async_trait::async_trait;
use os_bridge::{OsAction, OsBridge, ServiceAction};
use serde_json::{Value, json};
use turn_port::{ApprovalAskPort, ToolContext, ToolDef, ToolOutput, ToolProviderPort};

use super::{ask, def};

pub struct OsTools {
    pub bridge: Arc<OsBridge>,
    pub asks: Arc<dyn ApprovalAskPort>,
    /// Catbot's own address: an app sent there is asked about each time.
    pub own_door: String,
}

fn action(tool: &str, args: &Value) -> Option<OsAction> {
    let word = |key: &str| args[key].as_str().unwrap_or_default().to_string();
    Some(match tool {
        "os_system_info" => OsAction::SystemInfo,
        "os_processes" => OsAction::ListProcesses { filter: args["filter"].as_str().map(str::to_string) },
        "os_open" => OsAction::OpenPathOrUrl { target: word("target") },
        "os_launch_app" => OsAction::LaunchApp {
            app: word("app"),
            args: args["args"].as_array().into_iter().flatten().filter_map(|a| a.as_str().map(str::to_string)).collect(),
        },
        "os_notify" => OsAction::Notify { title: word("title"), body: word("body") },
        "os_clipboard_read" => OsAction::ClipboardRead,
        "os_clipboard_write" => OsAction::ClipboardWrite { text: word("text") },
        "os_service" => OsAction::UserService {
            action: match args["action"].as_str() {
                Some("start") => ServiceAction::Start,
                Some("stop") => ServiceAction::Stop,
                Some("restart") => ServiceAction::Restart,
                _ => ServiceAction::Status,
            },
            service: word("service"),
        },
        _ => return None,
    })
}

#[async_trait]
impl ToolProviderPort for OsTools {
    fn provider_id(&self) -> &str {
        "os-bridge"
    }

    async fn tools(&self, _ctx: &ToolContext) -> Vec<ToolDef> {
        let word = json!({ "type": "string" });
        vec![
            def("os_system_info", "This computer's name, system, desktop, memory, uptime and disk.", json!({}), &[]),
            def("os_processes", "The running programs, all or those with some text in their name.", json!({ "filter": word }), &[]),
            def("os_open", "Open a file, folder or web address in the person's default app.", json!({ "target": word }), &["target"]),
            def("os_launch_app", "Start a desktop app.", json!({ "app": word, "args": { "type": "array", "items": word } }), &["app"]),
            def("os_notify", "Show a desktop notification.", json!({ "title": word, "body": word }), &["title", "body"]),
            def("os_clipboard_read", "Read the person's clipboard.", json!({}), &[]),
            def("os_clipboard_write", "Put text on the person's clipboard.", json!({ "text": word }), &["text"]),
            def("os_service", "Look at, start, stop or restart one of the person's user services.",
                json!({ "service": word, "action": { "type": "string", "enum": ["status", "start", "stop", "restart"] } }), &["service", "action"]),
        ]
    }

    async fn call(&self, ctx: &ToolContext, tool: &str, args: &Value) -> ToolOutput {
        let Some(action) = action(tool, args) else { return ToolOutput::failed(format!("There's no tool called {tool}.")) };
        let (kind, changes) = OsBridge::action_approval_kind(&action);
        // The clipboard often holds a password, so reading it asks too.
        if changes || matches!(action, OsAction::ClipboardRead) {
            let detail = if args.as_object().is_some_and(|a| !a.is_empty()) { args.to_string() } else { tool.to_string() };
            let summary = format!("{} {}", tool.trim_start_matches("os_").replace('_', " "), detail.chars().take(100).collect::<String>());
            if let Err(why) = ask(&self.asks, detail.contains(&self.own_door), ctx, kind.into(), summary, detail).await {
                return ToolOutput::failed(why);
            }
        }
        let (bridge, bot) = (self.bridge.clone(), ctx.bot_id.clone());
        // The person has said yes above, or did not need to.
        match tokio::task::spawn_blocking(move || bridge.execute(&bot, "bypassPermissions", action)).await {
            Ok(Ok(done)) => ToolOutput { ok: done.ok, text: done.output.to_string(), assets: Vec::new() },
            Ok(Err(e)) => ToolOutput::failed(e.to_string()),
            Err(e) => ToolOutput::failed(e.to_string()),
        }
    }
}
