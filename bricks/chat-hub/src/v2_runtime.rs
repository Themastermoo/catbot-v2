//! Unified Multi-Engine Turn Loop, Confined File Tools, Direct OS Bridge, Plugins/MCP,
//! V1 Approval Levels, Smart Context Compaction, and Git Checkpoints + Undo.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use agent_team::SqliteAgentTeam;
use app_connectors::{McpTransport, SqliteAppConnectors};
use approval_gate::SqliteApprovalGate;
use approval_port::{ApprovalDecision, ApprovalPort, ApprovalRequest, ApprovalScope};
use engine_hub::{
    ChatTurnMessage, EngineError, EngineHub, EngineTurnRequest, NativeToolCall, ToolSpec,
};
use infer_port::TokenUsage;
use memory_index::SqliteMemoryIndex;
use os_bridge::{OsAction, OsBridge, ScriptShell, ServiceAction};
use project_hub::SqliteProjectHub;
use project_port::ProjectWorkspacePort;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use skills_runner::SqliteSkillsRunner;
use team_port::{AgentEnvelope, TeamBusPort};
use tokio::sync::watch;
use uuid::Uuid;
use workspace_tools::{WorkspaceTools, confine_path};

use crate::{
    BotProfile, BotTurnOutcome, ChatHubError, PendingToolApproval, SqliteChatHub, ToolTraceItem,
    extract_tool_call,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FolderAccess {
    pub path: PathBuf,
    /// `"read"` or `"write"`. Read-only folders stay read-only at every approval level.
    #[serde(default = "default_read_mode")]
    pub mode: String,
}

fn default_read_mode() -> String {
    "read".to_string()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadCheckpoint {
    pub id: i64,
    pub thread_id: Uuid,
    pub bot_id: String,
    pub workspace_dir: PathBuf,
    pub before_commit: String,
    pub after_commit: Option<String>,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct TurnStreamEvent {
    pub kind: String,
    pub payload: Value,
}

/// Returns the full JSON Schema tool catalog offered natively to local and cloud models.
pub fn build_tool_specs() -> Vec<ToolSpec> {
    vec![
        ToolSpec {
            name: "file_read".into(),
            description: "Read a UTF-8 file inside the bot's workspace or assigned folders.".into(),
            parameters: json!({
                "type": "object",
                "properties": { "path": { "type": "string" } },
                "required": ["path"]
            }),
        },
        ToolSpec {
            name: "file_list".into(),
            description: "List entries in a directory inside the bot's workspace or assigned folders.".into(),
            parameters: json!({
                "type": "object",
                "properties": { "path": { "type": "string" } }
            }),
        },
        ToolSpec {
            name: "file_search".into(),
            description: "Search for a text substring across files in the bot's workspace.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string" },
                    "path": { "type": "string" }
                },
                "required": ["query"]
            }),
        },
        ToolSpec {
            name: "file_write".into(),
            description: "Write or overwrite a file inside a writable folder (never read-only folders).".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string" },
                    "content": { "type": "string" }
                },
                "required": ["path", "content"]
            }),
        },
        ToolSpec {
            name: "file_edit".into(),
            description: "Replace an exact text target in a file inside a writable folder.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string" },
                    "target": { "type": "string" },
                    "replacement": { "type": "string" }
                },
                "required": ["path", "target", "replacement"]
            }),
        },
        ToolSpec {
            name: "run_command".into(),
            description: "Run a bash (Linux/Kubuntu) or PowerShell (Windows) script in the bot's workspace.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "command": { "type": "string" },
                    "shell": { "type": "string", "enum": ["auto", "bash", "powershell"] }
                },
                "required": ["command"]
            }),
        },
        ToolSpec {
            name: "os_system_info".into(),
            description: "Direct OS connector: inspect PC hostname, OS, desktop, RAM, uptime, and disk.".into(),
            parameters: json!({ "type": "object", "properties": {} }),
        },
        ToolSpec {
            name: "os_processes".into(),
            description: "Direct OS connector: list running processes (optional filter).".into(),
            parameters: json!({
                "type": "object",
                "properties": { "filter": { "type": "string" } }
            }),
        },
        ToolSpec {
            name: "os_open".into(),
            description: "Direct OS connector: open a file, folder, or URL in the default desktop app.".into(),
            parameters: json!({
                "type": "object",
                "properties": { "target": { "type": "string" } },
                "required": ["target"]
            }),
        },
        ToolSpec {
            name: "os_launch_app".into(),
            description: "Direct OS connector: launch a desktop application directly.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "app": { "type": "string" },
                    "args": { "type": "array", "items": { "type": "string" } }
                },
                "required": ["app"]
            }),
        },
        ToolSpec {
            name: "os_notify".into(),
            description: "Direct OS connector: show a native KDE Plasma / Windows desktop notification.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "title": { "type": "string" },
                    "body": { "type": "string" }
                },
                "required": ["title", "body"]
            }),
        },
        ToolSpec {
            name: "os_clipboard_read".into(),
            description: "Direct OS connector: read the desktop clipboard.".into(),
            parameters: json!({ "type": "object", "properties": {} }),
        },
        ToolSpec {
            name: "os_clipboard_write".into(),
            description: "Direct OS connector: copy text to the desktop clipboard.".into(),
            parameters: json!({
                "type": "object",
                "properties": { "text": { "type": "string" } },
                "required": ["text"]
            }),
        },
        ToolSpec {
            name: "os_service".into(),
            description: "Direct OS connector: check or control a Kubuntu systemd --user or Windows service.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "service": { "type": "string" },
                    "action": { "type": "string", "enum": ["status", "start", "stop", "restart"] }
                },
                "required": ["service", "action"]
            }),
        },
        ToolSpec {
            name: "memory_search".into(),
            description: "Search VaultCodex and bot memory notes.".into(),
            parameters: json!({
                "type": "object",
                "properties": { "query": { "type": "string" } },
                "required": ["query"]
            }),
        },
        ToolSpec {
            name: "project_list".into(),
            description: "List registered native Catbot V2 projects.".into(),
            parameters: json!({ "type": "object", "properties": {} }),
        },
        ToolSpec {
            name: "project_add_task".into(),
            description: "Create a task inside a native project.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "project_id": { "type": "string" },
                    "title": { "type": "string" }
                },
                "required": ["project_id", "title"]
            }),
        },
        ToolSpec {
            name: "team_delegate".into(),
            description: "Delegate a scoped sub-task to another bot on the team.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "to_bot": { "type": "string" },
                    "goal": { "type": "string" }
                },
                "required": ["to_bot", "goal"]
            }),
        },
        ToolSpec {
            name: "mcp_list_servers".into(),
            description: "List connected MCP plugin servers.".into(),
            parameters: json!({ "type": "object", "properties": {} }),
        },
        ToolSpec {
            name: "mcp_call".into(),
            description: "Call a tool exposed by a connected HTTP MCP plugin server.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "server_id": { "type": "string" },
                    "tool_name": { "type": "string" },
                    "arguments": { "type": "object" }
                },
                "required": ["server_id", "tool_name"]
            }),
        },
        ToolSpec {
            name: "skill_list".into(),
            description: "List available reusable skills registered in Catbot V2.".into(),
            parameters: json!({ "type": "object", "properties": {} }),
        },
        ToolSpec {
            name: "page_publish".into(),
            description: "Publish an interactive HTML/CSS/JS game, simulator, widget, or web app into the user's Artifact & Simulator Stage (Apps & Games tab, served sandboxed at /pages/{slug}) so the user can click to launch and play it right in the Stage panel.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "slug": { "type": "string", "description": "URL-safe lowercase slug (e.g. 'neon-breakout')." },
                    "title": { "type": "string", "description": "Display title shown in the Stage Apps & Games launcher." },
                    "html": { "type": "string", "description": "Complete self-contained HTML5 document (inline CSS/JS/Canvas)." }
                },
                "required": ["slug", "title", "html"]
            }),
        },
        ToolSpec {
            name: "email_draft".into(),
            description: "Create an approval-gated email draft in the outbox.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "account_id": { "type": "string" },
                    "to": { "type": "string" },
                    "subject": { "type": "string" },
                    "body": { "type": "string" }
                },
                "required": ["account_id", "to", "subject", "body"]
            }),
        },
    ]
}

/// Resolves a candidate path against allowed roots, enforcing write permission and symlink safety.
pub fn resolve_bot_path(
    bot: &BotProfile,
    default_workspace: &Path,
    project_roots: &[PathBuf],
    raw_path: &str,
    need_write: bool,
) -> Result<PathBuf, String> {
    let candidate = PathBuf::from(raw_path.trim());
    let primary_ws = bot
        .workspace_dir
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| default_workspace.to_path_buf());
    let _ = std::fs::create_dir_all(&primary_ws);

    // Check explicit extra_folders first: if a path lives in a read-only folder, refuse writes ALWAYS.
    for extra in &bot.extra_folders {
        if extra.path.exists()
            && let Ok(confined) = confine_path(&extra.path, &candidate)
        {
            if need_write && !extra.mode.eq_ignore_ascii_case("write") {
                return Err(format!(
                    "folder '{}' is read-only (writes refused at every approval level)",
                    extra.path.display()
                ));
            }
            return Ok(confined);
        }
    }

    if let Ok(confined) = confine_path(&primary_ws, &candidate) {
        return Ok(confined);
    }

    for root in project_roots {
        if root.exists()
            && let Ok(confined) = confine_path(root, &candidate)
        {
            return Ok(confined);
        }
    }

    Err(format!(
        "path '{}' is outside bot '{}' allowed folders (or escapes via symlink)",
        raw_path, bot.bot_id
    ))
}

fn check_file_write_approval(
    bot: &BotProfile,
    target: &Path,
    approval: &Arc<SqliteApprovalGate>,
) -> Result<(), PendingToolApproval> {
    match bot.approval_mode.as_str() {
        "bypassPermissions" | "acceptEdits" => Ok(()),
        "plan" => Err(PendingToolApproval {
            bot_id: bot.bot_id.clone(),
            action_kind: "fs.write".into(),
            summary: format!("Plan mode (read-only): blocked write to {}", target.display()),
        }),
        _ => {
            let req = ApprovalRequest {
                request_id: Uuid::new_v4(),
                bot_id: bot.bot_id.clone(),
                action_kind: "fs.write".into(),
                summary: format!("Write file {}", target.display()),
                detail: target.display().to_string(),
                proposed_scope: ApprovalScope::Once,
            };
            match approval.decide(&req) {
                Ok(ApprovalDecision::Allow(_)) => Ok(()),
                _ => Err(PendingToolApproval {
                    bot_id: bot.bot_id.clone(),
                    action_kind: "fs.write".into(),
                    summary: format!(
                        "Approve file write to {} for @{}",
                        target.display(),
                        bot.bot_id
                    ),
                }),
            }
        }
    }
}

/// Compacts older tool-result messages first when conversation character count exceeds threshold,
/// keeping the user's goal and the most recent steps intact.
pub fn compact_messages_for_context(msgs: &mut [ChatTurnMessage], max_chars: usize) {
    let total: usize = msgs.iter().map(|m| m.content.len()).sum();
    if total <= max_chars || msgs.len() <= 4 {
        return;
    }
    let keep_tail = 4;
    let end = msgs.len().saturating_sub(keep_tail);
    let mut current = total;
    for msg in msgs.iter_mut().take(end).skip(1) {
        if current <= max_chars {
            break;
        }
        if msg.content.starts_with("Tool ") && msg.content.len() > 260 {
            let before = msg.content.len();
            let head: String = msg.content.chars().take(180).collect();
            msg.content = format!("{head}… [compacted earlier tool output]");
            current = current.saturating_sub(before.saturating_sub(msg.content.len()));
        }
    }
}

/// Full V2 multi-engine turn runner supporting all 31 V1 AI engines, ordered fallbacks,
/// real file/command/direct-OS/MCP/plugin tools, V1 approval levels, checkpoints/Undo, and Stop.
#[allow(clippy::too_many_arguments)]
pub async fn run_bot_turn_v2<F>(
    hub: &SqliteChatHub,
    bot_id: &str,
    thread_id: Option<Uuid>,
    engine_override: Option<String>,
    model_override: Option<String>,
    user_text: &str,
    default_workspace_root: &Path,
    engine_hub: &Arc<EngineHub>,
    os_bridge: &Arc<OsBridge>,
    memory: &Arc<SqliteMemoryIndex>,
    projects: &Arc<SqliteProjectHub>,
    team: &Arc<SqliteAgentTeam>,
    approval: &Arc<SqliteApprovalGate>,
    apps: &Arc<SqliteAppConnectors>,
    skills: &Arc<SqliteSkillsRunner>,
    cancel_rx: watch::Receiver<bool>,
    mut on_event: F,
) -> Result<BotTurnOutcome, ChatHubError>
where
    F: FnMut(TurnStreamEvent),
{
    let bot = hub.get_bot(bot_id)?;
    let thread = match thread_id {
        Some(tid) => {
            let threads = hub.list_threads(bot_id)?;
            threads
                .into_iter()
                .find(|t| t.thread_id == tid)
                .ok_or(ChatHubError::UnknownThread(tid))?
        }
        None => hub.ensure_default_thread(bot_id)?,
    };

    let chosen_engine = engine_override
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| bot.engine_id.clone());
    let chosen_model = model_override
        .filter(|s| !s.trim().is_empty())
        .or_else(|| bot.model.clone())
        .or_else(|| {
            // Legacy V2 slot_id format `ollama:model`
            bot.default_slot_id
                .as_deref()
                .and_then(|s| s.strip_prefix("ollama:"))
                .map(str::to_string)
        });

    let workspace_dir = bot
        .workspace_dir
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| default_workspace_root.join("bots").join(&bot.bot_id));
    let _ = std::fs::create_dir_all(&workspace_dir);

    // Take a pre-turn git checkpoint inside the bot's workspace when possible.
    let approval_dyn: Arc<dyn ApprovalPort> = approval.clone();
    let ws_tools = WorkspaceTools::new(workspace_dir.clone(), bot.bot_id.clone(), approval_dyn).ok();
    let before_commit = ws_tools
        .as_ref()
        .and_then(|w| w.create_checkpoint("pre-turn").ok())
        .map(|c| c.commit_hash);

    // Persist incoming user message.
    let zero_usage = TokenUsage {
        prompt_tokens: 0,
        cached_prompt_tokens: 0,
        completion_tokens: 0,
    };
    hub.append_message(
        thread.thread_id,
        "user",
        "You",
        user_text,
        None,
        &zero_usage,
        &[],
    )?;

    let team_ids: Vec<String> = bot.team_id.clone().into_iter().collect();
    let owned_projects: Vec<_> = projects
        .list_projects()
        .unwrap_or_default()
        .into_iter()
        .filter(|p| p.has_bot_access(&bot.bot_id, &team_ids))
        .collect();
    let project_roots: Vec<PathBuf> = owned_projects.iter().map(|p| p.root_path.clone()).collect();
    let project_summary = if owned_projects.is_empty() {
        "none".to_string()
    } else {
        owned_projects
            .iter()
            .map(|p| format!("{} ({} -> {})", p.name, p.project_id, p.root_path.display()))
            .collect::<Vec<_>>()
            .join(", ")
    };

    let os_caps = os_bridge.capabilities();
    let sys_prompt = format!(
        "{}\n\nWorkspace folder: {}\nAssigned projects: {}\nOS direct connectors ({} / {}): {}\n\
         Approval mode: {}\n\
         You have real tools for files, shell/PowerShell commands, direct OS actions (notifications, clipboard, app launch, services, processes), MCP plugins, skills, pages, email drafts, memory search, projects, and team delegation.\n\
         Use native tool calls when available (or <tool_call>{{\"tool\":\"...\",\"args\":{{...}}}}</tool_call>). Answer directly when no tool is needed.",
        if bot.instructions.trim().is_empty() {
            format!("You are {}, a Catbot V2 assistant.", bot.name)
        } else {
            bot.instructions.clone()
        },
        workspace_dir.display(),
        project_summary,
        os_caps.platform,
        os_caps.desktop,
        os_caps.direct_connectors.join(", "),
        bot.approval_mode,
    );

    let history = hub.list_messages(thread.thread_id, 30)?;
    let mut convo: Vec<ChatTurnMessage> = history
        .into_iter()
        .map(|m| ChatTurnMessage {
            role: if m.role == "user" {
                "user".into()
            } else {
                "assistant".into()
            },
            content: m.content,
        })
        .collect();

    let is_local = matches!(chosen_engine.as_str(), "ollama" | "lmstudio");
    // V1 parity: unlimited local rounds (safety cap 100 per turn with Continue); 40 rounds for cloud APIs.
    let max_rounds: usize = if is_local { 100 } else { 40 };
    let tool_specs = build_tool_specs();
    let http_mcp = reqwest::Client::builder()
        .connect_timeout(std::time::Duration::from_secs(5))
        .build()
        .unwrap_or_else(|_| reqwest::Client::new());

    let mut tool_trace = Vec::new();
    let mut pending_approval: Option<PendingToolApproval> = None;
    let mut final_text = String::new();
    let mut total_usage = zero_usage.clone();
    let mut used_label = chosen_engine.clone();
    let mut fallback_note: Option<String> = None;
    let mut stopped_early = false;

    for round in 0..max_rounds {
        if *cancel_rx.borrow() {
            stopped_early = true;
            if final_text.is_empty() {
                final_text = "[Stopped by user]".into();
            }
            break;
        }
        compact_messages_for_context(&mut convo, if is_local { 28_000 } else { 120_000 });

        let req = EngineTurnRequest {
            engine_id: chosen_engine.clone(),
            model: chosen_model.clone(),
            effort: bot.effort.clone(),
            approval_mode: bot.approval_mode.clone(),
            system_prompt: sys_prompt.clone(),
            messages: convo.clone(),
            tools: tool_specs.clone(),
            workspace_dir: workspace_dir.clone(),
            max_tokens: 4096,
            ollama_num_ctx: 16_384,
        };

        let result = match engine_hub
            .run_turn_with_fallbacks(req, &bot.backups, cancel_rx.clone())
            .await
        {
            Ok(r) => r,
            Err(EngineError::Cancelled) => {
                stopped_early = true;
                if final_text.is_empty() {
                    final_text = "[Stopped by user]".into();
                }
                break;
            }
            Err(err) => return Err(ChatHubError::Engine(err.to_string())),
        };

        total_usage.prompt_tokens = total_usage
            .prompt_tokens
            .saturating_add(result.usage.prompt_tokens);
        total_usage.cached_prompt_tokens = total_usage
            .cached_prompt_tokens
            .saturating_add(result.usage.cached_prompt_tokens);
        total_usage.completion_tokens = total_usage
            .completion_tokens
            .saturating_add(result.usage.completion_tokens);

        used_label = format!("{}:{}", result.used_engine_id, result.used_model);
        if let Some(ref reason) = result.fallback_reason {
            fallback_note = Some(format!(
                "Answered by {} ({}) after fallback: {}",
                result.used_engine_name, result.used_model, reason
            ));
        }

        // Gather native tool calls first; fall back to <tool_call> text parsing when needed.
        let mut calls: Vec<NativeToolCall> = result.tool_calls;
        if calls.is_empty()
            && let Some((name, args)) = extract_tool_call(&result.text)
        {
            calls.push(NativeToolCall {
                id: format!("text-{round}"),
                name,
                arguments: args,
            });
        }

        if calls.is_empty() {
            final_text = result.text.trim().to_string();
            on_event(TurnStreamEvent {
                kind: "chat.delta".into(),
                payload: json!({
                    "thread_id": thread.thread_id,
                    "bot_id": bot.bot_id,
                    "text": final_text,
                    "engine": used_label,
                }),
            });
            break;
        }

        if !result.text.trim().is_empty() {
            convo.push(ChatTurnMessage {
                role: "assistant".into(),
                content: result.text.clone(),
            });
        }

        let mut hit_approval = false;
        for call in calls {
            let (ok, output_str, maybe_approval) = execute_v2_tool(
                &call.name,
                &call.arguments,
                &bot,
                &workspace_dir,
                &project_roots,
                os_bridge,
                memory,
                projects,
                team,
                approval,
                apps,
                skills,
                &http_mcp,
            )
            .await;

            let preview: String = output_str.chars().take(500).collect();
            tool_trace.push(ToolTraceItem {
                tool: call.name.clone(),
                args: call.arguments.clone(),
                ok,
                output_preview: preview.clone(),
            });
            on_event(TurnStreamEvent {
                kind: "chat.tool".into(),
                payload: json!({
                    "thread_id": thread.thread_id,
                    "bot_id": bot.bot_id,
                    "tool": call.name,
                    "ok": ok,
                    "preview": preview,
                }),
            });

            if let Some(pa) = maybe_approval {
                pending_approval = Some(pa);
                hit_approval = true;
                final_text = format!(
                    "Approval required before continuing: {}",
                    pending_approval.as_ref().unwrap().summary
                );
                break;
            }

            convo.push(ChatTurnMessage {
                role: "user".into(),
                content: format!(
                    "Tool '{}' result (ok={}):\n{}\nContinue answering the user's request.",
                    call.name, ok, output_str
                ),
            });
        }

        if hit_approval {
            break;
        }
        if round + 1 == max_rounds {
            stopped_early = true;
            final_text = format!(
                "Reached {max_rounds} tool steps. Click Continue to keep going."
            );
        }
    }

    if let Some(ref note) = fallback_note {
        final_text = format!("[{note}]\n\n{final_text}");
    }

    // Record post-turn git checkpoint if workspace had a pre-turn commit.
    if let Some(before) = before_commit {
        let after = ws_tools
            .as_ref()
            .and_then(|w| w.create_checkpoint("post-turn").ok())
            .map(|c| c.commit_hash);
        let _ = hub.record_checkpoint(thread.thread_id, &bot.bot_id, &workspace_dir, &before, after.as_deref());
    }

    let reply = hub.append_message(
        thread.thread_id,
        "assistant",
        &format!("@{}", bot.bot_id),
        &final_text,
        Some(&used_label),
        &total_usage,
        &tool_trace,
    )?;

    on_event(TurnStreamEvent {
        kind: "chat.done".into(),
        payload: json!({
            "thread_id": thread.thread_id,
            "bot_id": bot.bot_id,
            "engine": used_label,
            "stopped_early": stopped_early,
            "tool_steps": tool_trace.len(),
        }),
    });

    Ok(BotTurnOutcome {
        thread_id: thread.thread_id,
        bot_id: bot.bot_id,
        slot_id: used_label,
        reply,
        tool_trace,
        pending_approval,
    })
}

#[allow(clippy::too_many_arguments)]
async fn execute_v2_tool(
    tool: &str,
    args: &Value,
    bot: &BotProfile,
    workspace_dir: &Path,
    project_roots: &[PathBuf],
    os_bridge: &Arc<OsBridge>,
    memory: &Arc<SqliteMemoryIndex>,
    projects: &Arc<SqliteProjectHub>,
    team: &Arc<SqliteAgentTeam>,
    approval: &Arc<SqliteApprovalGate>,
    apps: &Arc<SqliteAppConnectors>,
    skills: &Arc<SqliteSkillsRunner>,
    http_mcp: &reqwest::Client,
) -> (bool, String, Option<PendingToolApproval>) {
    match tool {
        "file_read" => {
            let p = args["path"].as_str().unwrap_or("");
            match resolve_bot_path(bot, workspace_dir, project_roots, p, false) {
                Ok(full) => match std::fs::read_to_string(&full) {
                    Ok(txt) => (true, txt.chars().take(12_000).collect(), None),
                    Err(e) => (false, format!("read error: {e}"), None),
                },
                Err(e) => (false, e, None),
            }
        }
        "file_list" => {
            let p = args["path"].as_str().unwrap_or(".");
            match resolve_bot_path(bot, workspace_dir, project_roots, p, false) {
                Ok(dir) => match std::fs::read_dir(&dir) {
                    Ok(rd) => {
                        let mut names: Vec<String> = rd
                            .flatten()
                            .take(120)
                            .map(|e| {
                                let suffix = if e.path().is_dir() { "/" } else { "" };
                                format!("{}{suffix}", e.file_name().to_string_lossy())
                            })
                            .collect();
                        names.sort();
                        (true, names.join("\n"), None)
                    }
                    Err(e) => (false, format!("list error: {e}"), None),
                },
                Err(e) => (false, e, None),
            }
        }
        "file_search" => {
            let q = args["query"].as_str().unwrap_or("").to_ascii_lowercase();
            let p = args["path"].as_str().unwrap_or(".");
            if q.is_empty() {
                return (false, "query cannot be empty".into(), None);
            }
            match resolve_bot_path(bot, workspace_dir, project_roots, p, false) {
                Ok(root) => {
                    let mut hits = Vec::new();
                    if let Ok(rd) = std::fs::read_dir(&root) {
                        for ent in rd.flatten().take(200) {
                            let ep = ent.path();
                            if ep.is_file()
                                && let Ok(txt) = std::fs::read_to_string(&ep)
                            {
                                for (idx, line) in txt.lines().enumerate() {
                                    if line.to_ascii_lowercase().contains(&q) {
                                        hits.push(format!(
                                            "{}:{}: {}",
                                            ent.file_name().to_string_lossy(),
                                            idx + 1,
                                            line.chars().take(160).collect::<String>()
                                        ));
                                        if hits.len() >= 40 {
                                            break;
                                        }
                                    }
                                }
                            }
                            if hits.len() >= 40 {
                                break;
                            }
                        }
                    }
                    (
                        true,
                        if hits.is_empty() {
                            "No matches found.".into()
                        } else {
                            hits.join("\n")
                        },
                        None,
                    )
                }
                Err(e) => (false, e, None),
            }
        }
        "file_write" => {
            let p = args["path"].as_str().unwrap_or("");
            let content = args["content"].as_str().unwrap_or("");
            let full = match resolve_bot_path(bot, workspace_dir, project_roots, p, true) {
                Ok(f) => f,
                Err(e) => return (false, e, None),
            };
            if let Err(pa) = check_file_write_approval(bot, &full, approval) {
                return (false, pa.summary.clone(), Some(pa));
            }
            if let Some(parent) = full.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            match std::fs::write(&full, content) {
                Ok(()) => (
                    true,
                    format!("Wrote {} bytes to {}", content.len(), full.display()),
                    None,
                ),
                Err(e) => (false, format!("write error: {e}"), None),
            }
        }
        "file_edit" => {
            let p = args["path"].as_str().unwrap_or("");
            let target = args["target"].as_str().unwrap_or("");
            let replacement = args["replacement"].as_str().unwrap_or("");
            let full = match resolve_bot_path(bot, workspace_dir, project_roots, p, true) {
                Ok(f) => f,
                Err(e) => return (false, e, None),
            };
            if let Err(pa) = check_file_write_approval(bot, &full, approval) {
                return (false, pa.summary.clone(), Some(pa));
            }
            match std::fs::read_to_string(&full) {
                Ok(cur) => {
                    if !cur.contains(target) {
                        return (false, "target text not found in file".into(), None);
                    }
                    let next = cur.replacen(target, replacement, 1);
                    match std::fs::write(&full, next) {
                        Ok(()) => (true, format!("Edited {}", full.display()), None),
                        Err(e) => (false, format!("write error: {e}"), None),
                    }
                }
                Err(e) => (false, format!("read error: {e}"), None),
            }
        }
        "run_command" => {
            let cmd = args["command"].as_str().unwrap_or("");
            let shell = match args["shell"].as_str().unwrap_or("auto") {
                "bash" => ScriptShell::Bash,
                "powershell" => ScriptShell::PowerShell,
                _ => ScriptShell::Auto,
            };
            run_os_action_tool(
                os_bridge,
                bot,
                OsAction::RunScript {
                    shell,
                    script: cmd.to_string(),
                    cwd: workspace_dir.to_path_buf(),
                },
            )
        }
        "os_system_info" => run_os_action_tool(os_bridge, bot, OsAction::SystemInfo),
        "os_processes" => run_os_action_tool(
            os_bridge,
            bot,
            OsAction::ListProcesses {
                filter: args["filter"].as_str().map(str::to_string),
            },
        ),
        "os_open" => run_os_action_tool(
            os_bridge,
            bot,
            OsAction::OpenPathOrUrl {
                target: args["target"].as_str().unwrap_or("").into(),
            },
        ),
        "os_launch_app" => {
            let app = args["app"].as_str().unwrap_or("").to_string();
            let app_args: Vec<String> = args["args"]
                .as_array()
                .map(|arr| {
                    arr.iter()
                        .filter_map(|v| v.as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default();
            run_os_action_tool(os_bridge, bot, OsAction::LaunchApp { app, args: app_args })
        }
        "os_notify" => run_os_action_tool(
            os_bridge,
            bot,
            OsAction::Notify {
                title: args["title"].as_str().unwrap_or("Catbot V2").into(),
                body: args["body"].as_str().unwrap_or("").into(),
            },
        ),
        "os_clipboard_read" => run_os_action_tool(os_bridge, bot, OsAction::ClipboardRead),
        "os_clipboard_write" => run_os_action_tool(
            os_bridge,
            bot,
            OsAction::ClipboardWrite {
                text: args["text"].as_str().unwrap_or("").into(),
            },
        ),
        "os_service" => {
            let svc = args["service"].as_str().unwrap_or("").to_string();
            let act = match args["action"].as_str().unwrap_or("status") {
                "start" => ServiceAction::Start,
                "stop" => ServiceAction::Stop,
                "restart" => ServiceAction::Restart,
                _ => ServiceAction::Status,
            };
            run_os_action_tool(
                os_bridge,
                bot,
                OsAction::UserService {
                    action: act,
                    service: svc,
                },
            )
        }
        "memory_search" => {
            let q = args["query"].as_str().unwrap_or("");
            let teams: Vec<String> = bot.team_id.clone().into_iter().collect();
            match memory.query_for_bot(&bot.bot_id, &teams, q, 8) {
                Ok(hits) => (
                    true,
                    serde_json::to_string(&hits).unwrap_or_else(|_| "[]".into()),
                    None,
                ),
                Err(e) => (false, e.to_string(), None),
            }
        }
        "project_list" => match projects.list_projects() {
            Ok(list) => (
                true,
                serde_json::to_string(&list).unwrap_or_else(|_| "[]".into()),
                None,
            ),
            Err(e) => (false, e.to_string(), None),
        },
        "project_add_task" => {
            let pid_s = args["project_id"].as_str().unwrap_or("");
            let title = args["title"].as_str().unwrap_or("Untitled task");
            match Uuid::parse_str(pid_s) {
                Ok(pid) => match projects.create_task(pid, title.into(), Some(bot.bot_id.clone())) {
                    Ok(t) => (true, serde_json::to_string(&t).unwrap_or_default(), None),
                    Err(e) => (false, e.to_string(), None),
                },
                Err(_) => (false, format!("invalid project_id '{pid_s}'"), None),
            }
        }
        "team_delegate" => {
            let to_bot = args["to_bot"].as_str().unwrap_or("codemonkey");
            let goal = args["goal"].as_str().unwrap_or("");
            match team.dispatch(AgentEnvelope::Delegate {
                task_id: Uuid::new_v4(),
                from_bot: bot.bot_id.clone(),
                to_bot: to_bot.into(),
                goal: goal.into(),
                context_slice: json!({ "source": "chat-hub" }),
                max_steps: Some(4),
            }) {
                Ok(branch) => (
                    true,
                    serde_json::to_string(&branch).unwrap_or_default(),
                    None,
                ),
                Err(e) => (false, e.to_string(), None),
            }
        }
        "mcp_list_servers" => match apps.list_mcp_servers() {
            Ok(list) => (
                true,
                serde_json::to_string(&list).unwrap_or_else(|_| "[]".into()),
                None,
            ),
            Err(e) => (false, e.to_string(), None),
        },
        "mcp_call" => {
            let sid = args["server_id"].as_str().unwrap_or("");
            let tool_name = args["tool_name"].as_str().unwrap_or("");
            let tool_args = args.get("arguments").cloned().unwrap_or_else(|| json!({}));
            let servers = apps.list_mcp_servers().unwrap_or_default();
            let Some(srv) = servers.into_iter().find(|s| s.server_id == sid) else {
                return (false, format!("unknown MCP server '{sid}'"), None);
            };
            match srv.transport {
                McpTransport::Http => {
                    let mut req = http_mcp.post(&srv.target).json(&json!({
                        "jsonrpc": "2.0",
                        "id": 1,
                        "method": "tools/call",
                        "params": { "name": tool_name, "arguments": tool_args }
                    }));
                    if let Some(ev) = srv.env_vars.first()
                        && let Ok(tok) = std::env::var(ev)
                        && !tok.trim().is_empty()
                    {
                        req = req.bearer_auth(tok);
                    }
                    match req.send().await {
                        Ok(resp) => {
                            let body = resp.text().await.unwrap_or_default();
                            (true, body.chars().take(8000).collect(), None)
                        }
                        Err(e) => (false, format!("MCP HTTP call failed: {e}"), None),
                    }
                }
                McpTransport::Stdio => (
                    false,
                    "Stdio MCP call requires active stdio bridge session".into(),
                    None,
                ),
            }
        }
        "skill_list" => match skills.list_skills() {
            Ok(list) => (
                true,
                serde_json::to_string(&list).unwrap_or_else(|_| "[]".into()),
                None,
            ),
            Err(e) => (false, e.to_string(), None),
        },
        "page_publish" => {
            let slug = args["slug"].as_str().unwrap_or("");
            let title = args["title"].as_str().unwrap_or("Published Page");
            let html = args["html"].as_str().unwrap_or("");
            match apps.publish_page(
                slug.to_string(),
                title.to_string(),
                bot.bot_id.clone(),
                html.to_string(),
            ) {
                Ok(page) => (true, serde_json::to_string(&page).unwrap_or_default(), None),
                Err(e) => (false, e.to_string(), None),
            }
        }
        "email_draft" => {
            let acc = args["account_id"].as_str().unwrap_or("");
            let to = args["to"].as_str().unwrap_or("");
            let subject = args["subject"].as_str().unwrap_or("");
            let body = args["body"].as_str().unwrap_or("");
            match apps.create_email_draft(
                acc.to_string(),
                bot.bot_id.clone(),
                to.to_string(),
                subject.to_string(),
                body.to_string(),
            ) {
                Ok(d) => (true, serde_json::to_string(&d).unwrap_or_default(), None),
                Err(e) => (false, e.to_string(), None),
            }
        }
        other => (false, format!("unknown tool '{other}'"), None),
    }
}

fn run_os_action_tool(
    os_bridge: &Arc<OsBridge>,
    bot: &BotProfile,
    action: OsAction,
) -> (bool, String, Option<PendingToolApproval>) {
    let (kind, _) = OsBridge::action_approval_kind(&action);
    match os_bridge.execute(&bot.bot_id, &bot.approval_mode, action) {
        Ok(res) => (
            res.ok,
            serde_json::to_string(&res).unwrap_or_default(),
            None,
        ),
        Err(os_bridge::OsBridgeError::Denied(msg)) => (
            false,
            msg.clone(),
            Some(PendingToolApproval {
                bot_id: bot.bot_id.clone(),
                action_kind: kind.to_string(),
                summary: msg,
            }),
        ),
        Err(e) => (false, e.to_string(), None),
    }
}
