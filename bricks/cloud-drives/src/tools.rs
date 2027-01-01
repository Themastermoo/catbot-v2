//! Bot tool provider for `cloud-drives` (`provider_id = "cloud-drives"`).

use std::sync::Arc;

use async_trait::async_trait;
use serde_json::{Value, json};
use turn_port::{
    ApprovalAnswer, ApprovalAsk, ApprovalAskPort, ToolContext, ToolDef, ToolOutput,
    ToolProviderPort,
};
use uuid::Uuid;

use crate::{CloudDrives, KeepDriveAsset};

pub struct CloudDriveTools {
    drives: Arc<CloudDrives>,
    asks: Arc<dyn ApprovalAskPort>,
    keep_asset: Option<KeepDriveAsset>,
}

impl CloudDriveTools {
    pub fn new(
        drives: Arc<CloudDrives>,
        asks: Arc<dyn ApprovalAskPort>,
        keep_asset: Option<KeepDriveAsset>,
    ) -> Self {
        Self {
            drives,
            asks,
            keep_asset,
        }
    }
}

fn def(name: &str, description: &str, properties: Value, required: &[&str]) -> ToolDef {
    ToolDef {
        name: name.into(),
        description: description.into(),
        parameters: json!({
            "type": "object",
            "properties": properties,
            "required": required,
        }),
    }
}

#[async_trait]
impl ToolProviderPort for CloudDriveTools {
    fn provider_id(&self) -> &str {
        "cloud-drives"
    }

    async fn tools(&self, _ctx: &ToolContext) -> Vec<ToolDef> {
        let s = json!({ "type": "string" });
        let n = json!({ "type": "integer" });
        vec![
            def(
                "cloud_drives_list",
                "List the user's connected cloud drives (Google Drive, Proton Drive, OneDrive) with their account_id, provider, mode, and read/write permissions.",
                json!({}),
                &[],
            ),
            def(
                "cloud_drive_browse",
                "List files and folders inside a connected cloud drive (Google Drive, Proton Drive, or OneDrive).",
                json!({
                    "account_id": { "type": "string", "description": "Account UUID or drive label from cloud_drives_list" },
                    "path": { "type": "string", "description": "Folder path or folder ID (leave empty for root)" },
                    "limit": n
                }),
                &["account_id"],
            ),
            def(
                "cloud_drive_search",
                "Search files and folders by name across a connected cloud drive.",
                json!({
                    "account_id": s,
                    "query": s,
                    "limit": n
                }),
                &["account_id", "query"],
            ),
            def(
                "cloud_drive_read",
                "Read a text file from a connected cloud drive, or import a binary/PDF/image file into Catbot Artifacts.",
                json!({
                    "account_id": s,
                    "file": { "type": "string", "description": "File path or file ID from cloud_drive_browse/search" }
                }),
                &["account_id", "file"],
            ),
            def(
                "cloud_drive_upload",
                "Upload a text/Markdown/JSON file into a connected cloud drive (requires write access on that drive).",
                json!({
                    "account_id": s,
                    "folder": { "type": "string", "description": "Target folder path or ID (empty for root)" },
                    "filename": s,
                    "content": s
                }),
                &["account_id", "filename", "content"],
            ),
            def(
                "cloud_drive_mkdir",
                "Create a new folder inside a connected cloud drive (requires write access on that drive).",
                json!({
                    "account_id": s,
                    "parent": { "type": "string", "description": "Parent folder path or ID (empty for root)" },
                    "name": s
                }),
                &["account_id", "name"],
            ),
        ]
    }

    async fn call(&self, ctx: &ToolContext, tool: &str, args: &Value) -> ToolOutput {
        let word = |k: &str| args[k].as_str().unwrap_or_default().trim().to_string();
        match tool {
            "cloud_drives_list" => match self.drives.list_accounts() {
                Ok(accts) if accts.is_empty() => ToolOutput::ok(
                    "No cloud drives are connected yet. The user can connect Google Drive, Proton Drive, or OneDrive in the ☁ Drives card.",
                ),
                Ok(accts) => {
                    let lines: Vec<String> = accts
                        .iter()
                        .filter(|a| a.enabled)
                        .map(|a| {
                            format!(
                                "- {} [{}] (id: {}, mode: {}, access: {}, ready: {})",
                                a.label,
                                a.provider.display_name(),
                                a.account_id,
                                a.mode.as_str(),
                                a.access_mode.as_str(),
                                a.signed_in
                            )
                        })
                        .collect();
                    ToolOutput::ok(lines.join("\n"))
                }
                Err(e) => ToolOutput::failed(e.to_string()),
            },
            "cloud_drive_browse" => {
                let id = match self.drives.resolve_account_id(&word("account_id")) {
                    Ok(id) => id,
                    Err(e) => return ToolOutput::failed(e.to_string()),
                };
                let limit = args["limit"].as_u64().unwrap_or(60) as usize;
                match self.drives.list(id, &word("path"), limit).await {
                    Ok(entries) if entries.is_empty() => ToolOutput::ok("(empty folder)"),
                    Ok(entries) => ToolOutput::ok(format_entries(&entries)),
                    Err(e) => ToolOutput::failed(e.to_string()),
                }
            }
            "cloud_drive_search" => {
                let id = match self.drives.resolve_account_id(&word("account_id")) {
                    Ok(id) => id,
                    Err(e) => return ToolOutput::failed(e.to_string()),
                };
                let limit = args["limit"].as_u64().unwrap_or(40) as usize;
                match self.drives.search(id, &word("query"), limit).await {
                    Ok(entries) if entries.is_empty() => ToolOutput::ok("No matching files found."),
                    Ok(entries) => ToolOutput::ok(format_entries(&entries)),
                    Err(e) => ToolOutput::failed(e.to_string()),
                }
            }
            "cloud_drive_read" => {
                let id = match self.drives.resolve_account_id(&word("account_id")) {
                    Ok(id) => id,
                    Err(e) => return ToolOutput::failed(e.to_string()),
                };
                match self.drives.read_file(id, &word("file")).await {
                    Ok((name, mime, bytes)) => {
                        let is_text = mime.starts_with("text/")
                            || mime == "application/json"
                            || mime == "application/xml";
                        if is_text && let Ok(text) = String::from_utf8(bytes.clone()) {
                            let clipped: String = text.chars().take(12_000).collect();
                            let note = if text.chars().count() > 12_000 {
                                "\n…(truncated to 12,000 chars)"
                            } else {
                                ""
                            };
                            return ToolOutput::ok(format!("File: {name} ({mime})\n\n{clipped}{note}"));
                        }
                        if let Some(keep) = &self.keep_asset {
                            match keep(&name, &mime, bytes) {
                                Ok(asset_id) => ToolOutput::ok(format!(
                                    "Imported `{name}` ({mime}) into Catbot Artifacts (asset {asset_id})."
                                )),
                                Err(e) => ToolOutput::failed(e),
                            }
                        } else {
                            ToolOutput::ok(format!(
                                "Downloaded `{name}` ({mime}, {} bytes).",
                                bytes.len()
                            ))
                        }
                    }
                    Err(e) => ToolOutput::failed(e.to_string()),
                }
            }
            "cloud_drive_upload" => {
                if let Err(why) = self
                    .check_write_approval(
                        ctx,
                        "cloud_drive.upload",
                        format!("Upload `{}` to cloud drive", word("filename")),
                        format!("Account: {}, folder: {}", word("account_id"), word("folder")),
                    )
                    .await
                {
                    return ToolOutput::failed(why);
                }
                let id = match self.drives.resolve_account_id(&word("account_id")) {
                    Ok(id) => id,
                    Err(e) => return ToolOutput::failed(e.to_string()),
                };
                let content = args["content"].as_str().unwrap_or_default().as_bytes().to_vec();
                match self
                    .drives
                    .upload(id, &word("folder"), &word("filename"), content)
                    .await
                {
                    Ok(entry) => ToolOutput::ok(format!(
                        "Uploaded `{}` (id: {}) to cloud drive.",
                        entry.name, entry.id
                    )),
                    Err(e) => ToolOutput::failed(e.to_string()),
                }
            }
            "cloud_drive_mkdir" => {
                if let Err(why) = self
                    .check_write_approval(
                        ctx,
                        "cloud_drive.mkdir",
                        format!("Create folder `{}` in cloud drive", word("name")),
                        format!("Account: {}, parent: {}", word("account_id"), word("parent")),
                    )
                    .await
                {
                    return ToolOutput::failed(why);
                }
                let id = match self.drives.resolve_account_id(&word("account_id")) {
                    Ok(id) => id,
                    Err(e) => return ToolOutput::failed(e.to_string()),
                };
                match self.drives.mkdir(id, &word("parent"), &word("name")).await {
                    Ok(entry) => ToolOutput::ok(format!(
                        "Created folder `{}` (id: {}).",
                        entry.name, entry.id
                    )),
                    Err(e) => ToolOutput::failed(e.to_string()),
                }
            }
            other => ToolOutput::failed(format!("Unknown cloud drive tool: {other}")),
        }
    }
}

impl CloudDriveTools {
    async fn check_write_approval(
        &self,
        ctx: &ToolContext,
        kind: &str,
        summary: String,
        detail: String,
    ) -> Result<(), String> {
        if ctx.approval_mode == "plan" {
            return Err("In plan mode: describe the cloud drive change instead.".into());
        }
        if ctx.approval_mode == "bypassPermissions" {
            return Ok(());
        }
        let ask = ApprovalAsk {
            ask_id: Uuid::new_v4(),
            turn_id: ctx.turn_id,
            thread_id: ctx.thread_id,
            bot_id: ctx.bot_id.clone(),
            action_kind: kind.into(),
            summary,
            detail,
            choices: Vec::new(),
        };
        match self.asks.ask(ask).await {
            ans if ans.allows() => Ok(()),
            ApprovalAnswer::Deny { reason: Some(why) } => Err(format!("Denied: {why}")),
            _ => Err("The person said no.".into()),
        }
    }
}

fn format_entries(entries: &[crate::CloudEntry]) -> String {
    entries
        .iter()
        .map(|e| {
            let kind = if e.is_folder { "DIR " } else { "FILE" };
            let size = e
                .size_bytes
                .map(|b| format!(" ({b} B)"))
                .unwrap_or_default();
            format!("[{kind}] {} — id: `{}`{size}", e.name, e.id)
        })
        .collect::<Vec<_>>()
        .join("\n")
}
