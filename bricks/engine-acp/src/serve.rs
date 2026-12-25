//! An agent's own requests: permission for a step, and files.

use std::path::Path;
use std::sync::{Arc, Mutex};

use engine_kit::{Asker, Decision, RpcLink, Speaker, Workspace};
use engine_port::ApprovalMode;
use serde_json::{Value, json};

use crate::hear::{Heard, shown};

const MOST_READ: u64 = 10 * 1024 * 1024;

#[derive(Clone)]
pub struct Serving {
    pub link: RpcLink,
    pub asker: Asker,
    pub speaker: Speaker,
    pub heard: Arc<Mutex<Heard>>,
    pub workspace: Arc<Workspace>,
    pub mode: ApprovalMode,
}

impl Serving {
    pub async fn serve(&self, method: &str, id: &Value, params: &Value) {
        let answer = match method {
            // A question from Antigravity comes the same way as a permission; its call's id tells.
            // Any answer here would be Catbot choosing for the person, so it goes in the reply,
            // for their next message.
            "session/request_permission" if params["toolCall"]["toolCallId"].as_str().is_some_and(|id| id.starts_with("interaction_")) => {
                let mut asked = params["toolCall"]["title"].as_str().unwrap_or("Which would you like?").to_string();
                for name in params["options"].as_array().into_iter().flatten().filter_map(|o| o["name"].as_str()) {
                    asked.push_str(&format!("\n- {name}"));
                }
                self.speaker.paragraph();
                self.speaker.delta(&asked);
                self.speaker.paragraph();
                Ok(json!({ "outcome": { "outcome": "cancelled" } }))
            }
            "session/request_permission" => Ok(json!({ "outcome": self.permission(params).await })),
            "fs/read_text_file" => self.read(params).await,
            "fs/write_text_file" => self.write(params).await,
            _ => return self.link.refuse(id, -32601, "method not found").await,
        };
        match answer {
            Ok(result) => self.link.reply(id, result).await,
            Err(why) => self.link.refuse(id, -32602, &why).await,
        }
    }

    async fn permission(&self, params: &Value) -> Value {
        let call = &params["toolCall"];
        let (tool, mut input) = shown(call);
        let kind = call["kind"].as_str().unwrap_or_default();
        let changes_files = matches!(kind, "edit" | "delete" | "move");
        let mut paths: Vec<String> = call["locations"].as_array().into_iter().flatten().filter_map(|l| l["path"].as_str().map(str::to_string)).collect();
        paths.extend(["file_path", "path"].iter().filter_map(|k| input[*k].as_str().map(str::to_string)));
        // The change itself, for the person to see.
        if call["content"].as_array().is_some_and(|c| !c.is_empty()) {
            input["content"] = call["content"].clone();
        }
        let all_inside = !paths.is_empty() && paths.iter().all(|p| self.workspace.resolve(p).is_ok());
        let into_read_only = changes_files && paths.iter().any(|p| self.workspace.resolve_read(p).is_ok() && self.workspace.resolve(p).is_err());
        let allowed = match self.mode {
            _ if into_read_only => false,
            ApprovalMode::BypassPermissions => true,
            ApprovalMode::Plan if changes_files || kind == "execute" => false,
            ApprovalMode::AcceptEdits | ApprovalMode::Auto if changes_files && all_inside => true,
            _ => self.asker.ask(&tool, &input).await == Decision::Allow,
        };
        if allowed {
            let mut heard = self.heard.lock().unwrap_or_else(|e| e.into_inner());
            heard.approved.extend(paths.iter().filter_map(|p| self.workspace.resolve(p).ok()));
        }
        // "Once" first: a lasting yes is Catbot's to keep, not the program's.
        let want = if allowed { "allow" } else { "reject" };
        let options = params["options"].as_array().map(Vec::as_slice).unwrap_or_default();
        let of = |test: &dyn Fn(&str) -> bool| options.iter().find(|o| o["kind"].as_str().is_some_and(test)).and_then(|o| o["optionId"].as_str());
        match of(&|k| k == format!("{want}_once")).or_else(|| of(&|k| k.starts_with(want))) {
            Some(option) => json!({ "outcome": "selected", "optionId": option }),
            None => json!({ "outcome": "cancelled" }),
        }
    }

    async fn read(&self, params: &Value) -> Result<Value, String> {
        let path = self.workspace.resolve_read(absolute(params)?)?;
        let trouble = |e: std::io::Error| format!("couldn't read {}: {e}", path.display());
        let meta = tokio::fs::metadata(&path).await.map_err(trouble)?;
        if meta.len() > MOST_READ {
            return Err(format!("{} is too large to read as text ({} bytes)", path.display(), meta.len()));
        }
        let content = tokio::fs::read_to_string(&path).await.map_err(trouble)?;
        let (line, limit) = (params["line"].as_u64().unwrap_or(1).max(1), params["limit"].as_u64());
        if line == 1 && limit.is_none() {
            return Ok(json!({ "content": content }));
        }
        let some: Vec<&str> = content.split('\n').skip(line as usize - 1).take(limit.map_or(usize::MAX, |l| l as usize)).collect();
        Ok(json!({ "content": some.join("\n") }))
    }

    async fn write(&self, params: &Value) -> Result<Value, String> {
        let given = absolute(params)?;
        let mut path = self.workspace.resolve(given)?;
        let content = params["content"].as_str().ok_or("no content to write")?;
        match self.mode {
            ApprovalMode::Plan => return Err("Plan mode: writing files is not allowed.".into()),
            ApprovalMode::Default => {
                let said_yes = self.heard.lock().unwrap_or_else(|e| e.into_inner()).approved.remove(&path);
                if !said_yes {
                    let input = json!({ "file_path": path, "content": content });
                    if self.asker.ask("Write", &input).await != Decision::Allow {
                        return Err("The person refused this file write.".into());
                    }
                    // A link may have changed while the person was asked.
                    if self.workspace.resolve(given)? != path {
                        return Err("the file moved while the person was asked".into());
                    }
                }
            }
            _ => {}
        }
        if let Some(parent) = path.parent() {
            tokio::fs::create_dir_all(parent).await.map_err(|e| format!("couldn't make {}: {e}", parent.display()))?;
            path = self.workspace.resolve(given)?;
        }
        tokio::fs::write(&path, content).await.map_err(|e| format!("couldn't write {}: {e}", path.display()))?;
        Ok(json!({}))
    }
}

fn absolute(params: &Value) -> Result<&str, String> {
    let path = params["path"].as_str().ok_or("no path given")?;
    if Path::new(path).is_absolute() { Ok(path) } else { Err("file paths must be absolute".into()) }
}

