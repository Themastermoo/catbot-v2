//! Codex's own requests: a step that needs a yes goes to the person, unless the bot's level allows it.

use std::sync::{Arc, Mutex};

use engine_kit::{Asker, Decision, RpcLink};
use engine_port::ApprovalMode;
use serde_json::{Value, json};

use crate::hear::{Heard, change_input, files_of};

#[derive(Clone)]
pub struct Answering {
    pub link: RpcLink,
    pub asker: Asker,
    pub heard: Arc<Mutex<Heard>>,
    pub mode: ApprovalMode,
}

impl Answering {
    async fn allowed(&self, free: bool, tool: &str, input: Value) -> bool {
        self.mode != ApprovalMode::Plan && (free || self.asker.ask(tool, &input).await == Decision::Allow)
    }

    pub async fn serve(&self, method: &str, id: &Value, params: &Value) {
        let all_free = self.mode == ApprovalMode::BypassPermissions;
        let edits_free = all_free || matches!(self.mode, ApprovalMode::AcceptEdits | ApprovalMode::Auto);
        // Codex has asked in two ways; the older one has other words for the answers.
        let older = matches!(method, "execCommandApproval" | "applyPatchApproval");
        let decision = |yes: bool| match (older, yes) {
            (true, true) => "approved",
            (true, false) => "denied",
            (false, true) => "accept",
            (false, false) => "decline",
        };
        match method {
            "item/commandExecution/requestApproval" | "execCommandApproval" => {
                let command = match &params["command"] {
                    Value::Array(words) => words.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(" "),
                    other => other.as_str().unwrap_or_default().to_string(),
                };
                let mut input = json!({ "command": command });
                if let Some(why) = params["reason"].as_str() {
                    input["description"] = json!(why);
                }
                let yes = self.allowed(all_free, "Bash", input).await;
                self.link.reply(id, json!({ "decision": decision(yes) })).await;
            }
            "item/fileChange/requestApproval" | "applyPatchApproval" => {
                let changes = if older {
                    params["fileChanges"].clone()
                } else {
                    self.heard.lock().unwrap_or_else(|e| e.into_inner()).changes.get(params["itemId"].as_str().unwrap_or_default()).cloned().unwrap_or_default()
                };
                let files = match changes.as_object() {
                    Some(by_path) => by_path.keys().cloned().collect(),
                    None => files_of(&changes),
                };
                // The person sees the change itself, not only the file's name.
                let mut input = change_input(&files);
                input["changes"] = changes;
                if let Some(why) = params["reason"].as_str() {
                    input["reason"] = json!(why);
                }
                // A change that reaches outside the bot's folders says so, and always asks.
                let outside = params["grantRoot"].is_string();
                if outside {
                    input["wants_access_to"] = params["grantRoot"].clone();
                }
                let yes = self.allowed(all_free || (edits_free && !outside), "Edit", input).await;
                self.link.reply(id, json!({ "decision": decision(yes) })).await;
            }
            "item/permissions/requestApproval" => {
                let input = json!({ "description": params["reason"].as_str().unwrap_or("Codex asks for more access"), "permissions": params["permissions"] });
                let granted = if self.allowed(all_free, "Permissions", input).await { params["permissions"].clone() } else { json!({}) };
                self.link.reply(id, json!({ "permissions": granted, "scope": "turn" })).await;
            }
            // Catbot's own tools ask for themselves; nothing else may ask the person mid-tool.
            "mcpServer/elicitation/request" => self.link.reply(id, json!({ "action": "decline" })).await,
            _ => self.link.refuse(id, -32601, "Catbot doesn't answer that").await,
        }
    }
}
