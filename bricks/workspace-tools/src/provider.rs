//! The file and command tools as `bot.tools/v1`.
//!
//! Reading never asks. Writing asks unless the bot may edit freely; a command asks unless the bot
//! runs everything. In plan mode neither happens.

use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use serde_json::{Value, json};
use turn_port::{ApprovalAnswer, ApprovalAsk, ApprovalAskPort, ToolContext, ToolDef, ToolOutput, ToolProviderPort};
use uuid::Uuid;

use crate::command::{COMMAND_TIME, CommandSandboxHook, command_kind, run_command_for};
use crate::folders::Folders;
use crate::reading::{MOST_LINES, Part, read_part, search};

/// Cap on a single file read or edited as text.
const MAX_FILE_BYTES: u64 = 10 * 1024 * 1024;
const MOST_ENTRIES: usize = 500;
/// How much of a change the question shows.
const MOST_DETAIL: usize = 20_000;

pub const WRITE_KIND: &str = "fs.write";

/// Says which folders a bot may use in this turn. The host knows; None: no such bot.
pub trait BotFolders: Send + Sync {
    fn folders(&self, ctx: &ToolContext) -> Option<Folders>;
}

pub struct WorkspaceToolProvider {
    folders: Arc<dyn BotFolders>,
    asks: Arc<dyn ApprovalAskPort>,
    sandbox: Option<Arc<dyn CommandSandboxHook>>,
}

impl WorkspaceToolProvider {
    pub fn new(folders: Arc<dyn BotFolders>, asks: Arc<dyn ApprovalAskPort>) -> Self {
        Self { folders, asks, sandbox: None }
    }

    pub fn with_sandbox(mut self, sandbox: Arc<dyn CommandSandboxHook>) -> Self {
        self.sandbox = Some(sandbox);
        self
    }

    async fn ask(&self, ctx: &ToolContext, kind: String, summary: String, detail: String) -> Result<(), String> {
        let ask = ApprovalAsk {
            ask_id: Uuid::new_v4(),
            turn_id: ctx.turn_id,
            thread_id: ctx.thread_id,
            bot_id: ctx.bot_id.clone(),
            action_kind: kind,
            summary,
            detail,
            choices: Vec::new(),
        };
        match self.asks.ask(ask).await {
            answer if answer.allows() => Ok(()),
            ApprovalAnswer::Deny { reason: Some(why) } => Err(format!("The person said no: {why}")),
            _ => Err("The person said no.".into()),
        }
    }

    async fn run(&self, ctx: &ToolContext, tool: &str, args: &Value) -> Result<String, String> {
        let ws = self.folders.folders(ctx).ok_or("Catbot does not know this bot's folders.")?;
        let text = |key: &str| args[key].as_str().map(str::to_string).ok_or_else(|| format!("{tool} needs {key}"));
        let free_edits = matches!(ws.mode.as_str(), "acceptEdits" | "auto" | "bypassPermissions");
        if ws.mode == "plan" && matches!(tool, "write_file" | "edit_file" | "run_command") {
            return Err("This bot is in plan mode: it may look, but change nothing. Describe the change instead.".into());
        }
        match tool {
            "read_file" => {
                let file = ws.resolve_read(&text("path")?)?;
                let whole = read_text(&file, "read").await?;
                let lines: Vec<&str> = whole.lines().collect();
                read_part(&lines, &part_of(args))
            }
            "list_files" => {
                let dir = ws.resolve_read(args["path"].as_str().unwrap_or("."))?;
                tokio::task::spawn_blocking(move || list(&ws, dir)).await.map_err(|e| e.to_string())?
            }
            "search_files" => {
                let dir = ws.resolve_read(args["path"].as_str().unwrap_or("."))?;
                let wanted = text("text")?.to_lowercase();
                if wanted.trim().is_empty() {
                    return Err("search_files needs some text to look for".into());
                }
                tokio::task::spawn_blocking(move || search(&ws, &dir, &wanted)).await.map_err(|e| e.to_string())
            }
            "write_file" => {
                let given = text("path")?;
                let content = text("content")?;
                let file = ws.resolve(&given)?;
                if !free_edits {
                    self.ask(ctx, WRITE_KIND.into(), format!("Write {}", file.display()), clip(&content)).await?;
                }
                // Looked at again after the wait: a link may have changed under it.
                let file = ws.resolve(&given)?;
                if let Some(parent) = file.parent() {
                    tokio::fs::create_dir_all(parent).await.map_err(|e| format!("couldn't make {}: {e}", parent.display()))?;
                }
                tokio::fs::write(&file, &content).await.map_err(|e| format!("couldn't write {}: {e}", file.display()))?;
                Ok(format!("Wrote {} ({} bytes).", file.display(), content.len()))
            }
            "edit_file" => {
                let given = text("path")?;
                let (old, new) = (text("old_text")?, text("new_text")?);
                if old.is_empty() {
                    return Err("edit_file needs the old_text to replace".into());
                }
                let file = ws.resolve(&given)?;
                edited(&file, &old, &new).await?;
                if !free_edits {
                    let detail = format!("Replace:\n{}\n\nWith:\n{}", clip(&old), clip(&new));
                    self.ask(ctx, WRITE_KIND.into(), format!("Edit {}", file.display()), detail).await?;
                }
                let file = ws.resolve(&given)?;
                let next = edited(&file, &old, &new).await?;
                tokio::fs::write(&file, next).await.map_err(|e| format!("couldn't write {}: {e}", file.display()))?;
                Ok(format!("Edited {}.", file.display()))
            }
            "run_command" => {
                let command = text("command")?;
                if command.trim().is_empty() {
                    return Err("run_command needs a command".into());
                }
                // Catbot can't tell from the words what a command does there.
                let guarded = ws.names_guarded(&command);
                if ws.mode != "bypassPermissions" || guarded {
                    let kind = if guarded { "command!".into() } else { command_kind(&command) };
                    let short: String = command.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(120).collect();
                    self.ask(ctx, kind, format!("Run {short}"), command.clone()).await?;
                }
                let wrapped = if let Some(ref sb) = self.sandbox {
                    sb.wrap(&ctx.bot_id, &ws.folder, &command, &ws.roots, &ws.read_only)?
                } else {
                    None
                };
                run_command_for(&command, &ws.folder, COMMAND_TIME, wrapped).await
            }
            other => Err(format!("There's no tool called {other}.")),
        }
    }
}

fn part_of(args: &Value) -> Part {
    let section = args["section"].as_str().map(|s| s.trim().trim_start_matches('#').trim()).filter(|s| !s.is_empty());
    match (section, args["offset"].as_u64(), args["limit"].as_u64()) {
        (Some(section), ..) => Part::Section(section.to_string()),
        (None, None, None) => Part::Start,
        (None, offset, limit) => Part::Lines {
            offset: offset.unwrap_or(1).max(1) as usize,
            limit: limit.map_or(MOST_LINES, |l| l as usize).clamp(1, MOST_LINES),
        },
    }
}

async fn read_text(file: &std::path::Path, what: &str) -> Result<String, String> {
    let failed = |e: std::io::Error| format!("couldn't read {}: {e}", file.display());
    let meta = tokio::fs::metadata(file).await.map_err(failed)?;
    if !meta.is_file() {
        return Err(format!("{} isn't a file", file.display()));
    }
    if meta.len() > MAX_FILE_BYTES {
        return Err(format!("{} is too large to {what} as text ({} bytes)", file.display(), meta.len()));
    }
    let bytes = tokio::fs::read(file).await.map_err(failed)?;
    if bytes.contains(&0) {
        return Err(format!("{} isn't a text file", file.display()));
    }
    if what == "edit" {
        // Written back whole, so a byte that isn't text would be lost.
        return String::from_utf8(bytes).map_err(|_| format!("{} isn't plain UTF-8 text", file.display()));
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// The file with its one `old` replaced.
async fn edited(file: &std::path::Path, old: &str, new: &str) -> Result<String, String> {
    let text = read_text(file, "edit").await?;
    match text.matches(old).count() {
        0 => Err(format!("old_text isn't in {}; read the file and copy it exactly.", file.display())),
        1 => Ok(text.replacen(old, new, 1)),
        n => Err(format!("old_text is in {} {n} times; include more around it so it's there once.", file.display())),
    }
}

fn list(ws: &Folders, dir: PathBuf) -> Result<String, String> {
    let read = std::fs::read_dir(&dir).map_err(|e| format!("couldn't list {}: {e}", dir.display()))?;
    let hider = ws.hider();
    let mut names: Vec<String> = read
        .flatten()
        .filter(|e| e.path().canonicalize().map_or(true, |real| !hider.hides(&real)))
        .map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            if e.path().is_dir() { format!("{name}/") } else { name }
        })
        .collect();
    names.sort();
    let total = names.len();
    names.truncate(MOST_ENTRIES);
    let mut out = names.join("\n");
    if total > MOST_ENTRIES {
        out.push_str(&format!("\n… and {} more", total - MOST_ENTRIES));
    }
    Ok(if out.is_empty() { "(empty folder)".into() } else { out })
}

fn clip(text: &str) -> String {
    match text.char_indices().nth(MOST_DETAIL) {
        Some((at, _)) => format!("{}\n… ({} bytes in all)", &text[..at], text.len()),
        None => text.to_string(),
    }
}

#[async_trait]
impl ToolProviderPort for WorkspaceToolProvider {
    fn provider_id(&self) -> &str {
        "workspace-tools"
    }

    async fn tools(&self, ctx: &ToolContext) -> Vec<ToolDef> {
        if self.folders.folders(ctx).is_none() {
            return Vec::new();
        }
        let path = json!({ "type": "string", "description": "A file path, relative to your working folder or absolute inside one of your folders." });
        let dir = json!({ "type": "string", "description": "A folder; your working folder if left out." });
        let words = json!({ "type": "string" });
        let tool = |name: &str, description: &str, properties: Value, required: &[&str]| ToolDef {
            name: name.into(),
            description: description.into(),
            parameters: json!({ "type": "object", "properties": properties, "required": required }),
        };
        vec![
            tool("read_file", "Read a text file. A long file shows its start and its headings: then ask for one part, by section (a heading's text) or by offset (the first line, from 1) and limit (how many lines).",
                json!({ "path": path, "section": { "type": "string", "description": "A heading's text: just that part of the file." }, "offset": { "type": "integer" }, "limit": { "type": "integer" } }), &["path"]),
            tool("list_files", "List a folder's files and folders (folders end with /).", json!({ "path": dir }), &[]),
            tool("search_files", "Find files under a folder whose name or lines contain some text (any case): each file with a note's summary and its first matching lines, to choose what to read.",
                json!({ "text": words, "path": dir }), &["text"]),
            tool("write_file", "Write a whole text file, making its folders if needed. Replaces the file if it exists.",
                json!({ "path": path, "content": words }), &["path", "content"]),
            tool("edit_file", "Replace one exact piece of a text file with new text. old_text must appear exactly once.",
                json!({ "path": path, "old_text": words, "new_text": words }), &["path", "old_text", "new_text"]),
            tool("run_command", "Run a shell command in your working folder and get what it prints. It stops after two minutes; if it's stopped, whether it finished is unknown, so check before running it again.",
                json!({ "command": words }), &["command"]),
        ]
    }

    async fn call(&self, ctx: &ToolContext, tool: &str, args: &Value) -> ToolOutput {
        match self.run(ctx, tool, args).await {
            Ok(text) => ToolOutput::ok(text),
            Err(text) => ToolOutput::failed(text),
        }
    }
}
