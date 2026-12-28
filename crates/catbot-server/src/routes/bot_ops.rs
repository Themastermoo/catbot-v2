//! Bot settings history with undo + Move a bot from Grok Bot (`grok-bot-export`).

use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::extract::{Path as AxumPath, State};
use axum::http::StatusCode;
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use chat_hub::BotProfile;
use chrono::Utc;
use rusqlite::{OptionalExtension, params};
use serde::Deserialize;
use serde_json::{Value, json};
use sql_ledger::{SqlLedger, SqlMigration};

use crate::assembly::AssembledHost;

pub const HISTORY_SQL_BLOCK: &str = "bot_settings_history";
const MAX_EXPORT_BYTES: usize = 4 * 1024 * 1024;

pub const GROK_EXPORT_PROMPT: &str = r#"I am moving you to Catbot V2 on my own computer. Please export your setup WITHOUT any API keys, passwords, cookies, or private tokens.

Write one JSON document with this exact shape and save it as `grok-bot-export-<your-name>.json` in my Downloads folder (or reply with it inside a single ```json code block):

```json
{
  "format": "grok-bot-export",
  "version": 1,
  "bot": {
    "name": "Your Name",
    "role": "Short role description",
    "instructions": "Your full system instructions and working style",
    "color": "teal"
  },
  "memories": [
    { "title": "Topic", "content": "Important facts you remember" }
  ],
  "skills": [
    { "name": "Skill name", "description": "What it does", "instructions": "Steps" }
  ]
}
```"#;

pub fn migrations() -> Vec<SqlMigration> {
    vec![SqlMigration {
        block_id: HISTORY_SQL_BLOCK.into(),
        revision: 1,
        description: "create bot_settings_history table".into(),
        sql: "CREATE TABLE IF NOT EXISTS bot_settings_history (
                  id INTEGER PRIMARY KEY AUTOINCREMENT,
                  bot_id TEXT NOT NULL,
                  summary TEXT NOT NULL,
                  snapshot_json TEXT NOT NULL,
                  saved_at TEXT NOT NULL
              );
              CREATE INDEX IF NOT EXISTS idx_bot_settings_history_bot
                  ON bot_settings_history(bot_id, id DESC);"
            .into(),
    }]
}

pub fn ensure_history_table(ledger: &mut SqlLedger) {
    let _ = ledger.apply_migrations(&migrations());
}

pub fn summarize_diff(before: &BotProfile, after: &BotProfile) -> String {
    let mut parts = Vec::new();
    if before.name != after.name {
        parts.push(format!("name -> {}", after.name));
    }
    if before.title != after.title {
        parts.push("role".into());
    }
    if before.engine_id != after.engine_id || before.model != after.model {
        parts.push(format!("AI -> {}", after.engine_id));
    }
    if before.approval_mode != after.approval_mode {
        parts.push(format!("approval -> {}", after.approval_mode));
    }
    if before.instructions != after.instructions {
        parts.push("instructions".into());
    }
    if before.team_id != after.team_id {
        parts.push("team".into());
    }
    if before.extra_folders != after.extra_folders || before.workspace_dir != after.workspace_dir {
        parts.push("folders".into());
    }
    if parts.is_empty() {
        "settings saved".into()
    } else {
        parts.join(", ")
    }
}

pub fn record_bot_snapshot(host: &AssembledHost, before: &BotProfile, summary: &str) {
    let Ok(snapshot_json) = serde_json::to_string(before) else {
        return;
    };
    let mut guard = host.ledger.lock().unwrap();
    ensure_history_table(&mut guard);
    let _ = guard.connection().execute(
        "INSERT INTO bot_settings_history (bot_id, summary, snapshot_json, saved_at)
         VALUES (?1, ?2, ?3, ?4)",
        params![before.bot_id, summary, snapshot_json, Utc::now().to_rfc3339()],
    );
}

pub fn home() -> Router<Arc<AssembledHost>> {
    Router::new()
        .route("/rpc/v1/bots/{id}", delete(delete_bot))
        .route("/rpc/v1/bots/{id}/archive", post(set_bot_archived))
        .route("/rpc/v1/bots/{id}/history", get(list_bot_history))
        .route("/rpc/v1/bots/{id}/history/{rev_id}/restore", post(restore_bot_history))
        .route("/rpc/v1/os/run-snippet", post(run_snippet_in_terminal))
        .route("/rpc/v1/import/grok-bot", get(scan_grok_exports).post(import_grok_bot))
}

async fn delete_bot(
    State(host): State<Arc<AssembledHost>>,
    AxumPath(bot_id): AxumPath<String>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let deleted = host
        .chat_hub
        .delete_bot(&bot_id)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))))?;
    if !deleted {
        return Err((StatusCode::NOT_FOUND, Json(json!({ "error": "Bot not found." }))));
    }

    if host.get_chief_bot_id().as_deref() == Some(bot_id.as_str()) {
        let _ = host.set_chief_bot_id(None);
    }
    let _ = host.team.crew.set_archived(&bot_id, false);

    let mut prefs = crate::local_prefs::LocalModelPrefs::load(&host.home_dir);
    if prefs.is_pitcrew(&bot_id) {
        prefs.set_pitcrew(&bot_id, false);
        let _ = prefs.save(&host.home_dir);
    }

    {
        let mut guard = host.ledger.lock().unwrap();
        ensure_history_table(&mut guard);
        let _ = guard.connection().execute(
            "DELETE FROM bot_settings_history WHERE bot_id = ?1",
            params![&bot_id],
        );
    }

    host.publish("bots.changed", "chat-hub", json!({ "deleted": bot_id }));
    host.publish("teams.changed", "chat-hub", json!({ "bot_deleted": bot_id }));
    Ok(Json(json!({ "ok": true, "deleted": bot_id })))
}

#[derive(Deserialize)]
struct ArchiveBotReq {
    archived: bool,
}

async fn set_bot_archived(
    State(host): State<Arc<AssembledHost>>,
    AxumPath(bot_id): AxumPath<String>,
    Json(req): Json<ArchiveBotReq>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    if req.archived && host.get_chief_bot_id().as_deref() == Some(bot_id.as_str()) {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Clear Chief of Staff before archiving that bot." })),
        ));
    }
    host.team
        .crew
        .set_archived(&bot_id, req.archived)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e }))))?;
    host.publish("bots.changed", "chat-hub", json!({ "bot_id": bot_id, "archived": req.archived }));
    Ok(Json(json!({ "ok": true, "bot_id": bot_id, "archived": req.archived })))
}

#[derive(Deserialize)]
struct RunSnippetReq {
    lang: String,
    code: String,
}

fn spawn_snippet_terminal(lang: &str, code: &str) -> Result<&'static str, String> {
    let trimmed = code.trim();
    if trimmed.is_empty() {
        return Err("Snippet is empty.".into());
    }
    let lower = lang.trim().to_ascii_lowercase();
    let is_ps = matches!(lower.as_str(), "powershell" | "pwsh" | "ps1");
    let is_cmd = matches!(lower.as_str(), "cmd" | "bat" | "batch");

    #[cfg(target_os = "windows")]
    {
        use std::process::{Command, Stdio};
        if is_cmd {
            Command::new("cmd.exe")
                .args(["/K", trimmed])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .map_err(|e| format!("Could not launch cmd.exe: {e}"))?;
            return Ok("cmd.exe");
        }
        let ps = if Command::new("pwsh").arg("--version").output().is_ok() { "pwsh" } else { "powershell.exe" };
        Command::new(ps)
            .args(["-NoExit", "-Command", trimmed])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("Could not launch {ps}: {e}"))?;
        return Ok(ps);
    }

    #[cfg(not(target_os = "windows"))]
    {
        use std::process::{Command, Stdio};
        let _ = is_cmd;
        let shell_args: Vec<String> = if is_ps {
            vec!["pwsh".into(), "-NoExit".into(), "-Command".into(), trimmed.into()]
        } else {
            let shell = if lower == "zsh" { "zsh" } else if lower == "fish" { "fish" } else { "bash" };
            vec![shell.into(), "-c".into(), format!("{trimmed}\nprintf '\\n--- Done (exit %d) ---\\n' \"$?\"")]
        };

        // Prefer KDE Konsole on Kubuntu with --hold so output & sudo prompts stay visible.
        let candidates: &[(&str, Vec<String>)] = &[
            ("konsole", {
                let mut a = vec!["--hold".into(), "-e".into()];
                a.extend(shell_args.clone());
                a
            }),
            ("x-terminal-emulator", {
                let mut a = vec!["-e".into()];
                a.extend(shell_args.clone());
                a
            }),
            ("gnome-terminal", {
                let mut a = vec!["--".into()];
                a.extend(shell_args.clone());
                a
            }),
            ("kitty", {
                let mut a = vec!["--hold".into()];
                a.extend(shell_args.clone());
                a
            }),
            ("xterm", {
                let mut a = vec!["-hold".into(), "-e".into()];
                a.extend(shell_args.clone());
                a
            }),
        ];
        for (term, args) in candidates {
            if Command::new(term)
                .args(args)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .is_ok()
            {
                return Ok(term);
            }
        }
        Err("No terminal emulator (konsole, x-terminal-emulator, gnome-terminal, kitty, xterm) was found.".into())
    }
}

async fn run_snippet_in_terminal(
    Json(req): Json<RunSnippetReq>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let lang = req.lang;
    let code = req.code;
    let term = tokio::task::spawn_blocking(move || spawn_snippet_terminal(&lang, &code))
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))))?
        .map_err(|e| (StatusCode::BAD_REQUEST, Json(json!({ "error": e }))))?;
    Ok(Json(json!({ "ok": true, "terminal": term })))
}

async fn list_bot_history(
    State(host): State<Arc<AssembledHost>>,
    AxumPath(bot_id): AxumPath<String>,
) -> Json<Value> {
    let mut guard = host.ledger.lock().unwrap();
    ensure_history_table(&mut guard);
    let mut rows = Vec::new();
    if let Ok(mut stmt) = guard.connection().prepare(
        "SELECT id, bot_id, summary, snapshot_json, saved_at
         FROM bot_settings_history
         WHERE bot_id = ?1
         ORDER BY id DESC
         LIMIT 30",
    ) && let Ok(iter) = stmt.query_map(params![bot_id], |r| {
        let snap_raw: String = r.get(3)?;
        let snap: Value = serde_json::from_str(&snap_raw).unwrap_or(Value::Null);
        Ok(json!({
            "id": r.get::<_, i64>(0)?,
            "bot_id": r.get::<_, String>(1)?,
            "summary": r.get::<_, String>(2)?,
            "saved_at": r.get::<_, String>(4)?,
            "snapshot": snap,
        }))
    }) {
        rows.extend(iter.flatten());
    }
    Json(json!({ "revisions": rows }))
}

async fn restore_bot_history(
    State(host): State<Arc<AssembledHost>>,
    AxumPath((bot_id, rev_id)): AxumPath<(String, i64)>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let snap_raw: Option<String> = {
        let mut guard = host.ledger.lock().unwrap();
        ensure_history_table(&mut guard);
        guard
            .connection()
            .query_row(
                "SELECT snapshot_json FROM bot_settings_history WHERE id = ?1 AND bot_id = ?2",
                params![rev_id, bot_id],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))))?
    };
    let Some(raw) = snap_raw else {
        return Err((StatusCode::NOT_FOUND, Json(json!({ "error": "Revision not found." }))));
    };
    let mut target: BotProfile = serde_json::from_str(&raw)
        .map_err(|e| (StatusCode::BAD_REQUEST, Json(json!({ "error": e.to_string() }))))?;
    target.bot_id = bot_id.clone();

    if let Ok(current) = host.chat_hub.get_bot(&bot_id) {
        record_bot_snapshot(&host, &current, &format!("before restore #{rev_id}"));
    }
    let saved = host
        .chat_hub
        .upsert_bot(target)
        .map_err(|e| (StatusCode::BAD_REQUEST, Json(json!({ "error": e.to_string() }))))?;
    host.publish("bots.changed", "chat-hub", json!({ "bot_id": bot_id }));
    Ok(Json(json!({ "ok": true, "bot": saved })))
}

fn downloads_dir() -> Option<PathBuf> {
    std::env::var_os("HOME").map(|h| PathBuf::from(h).join("Downloads"))
}

fn is_grok_export_filename(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    !name.contains('/')
        && !name.contains('\\')
        && !name.contains("..")
        && lower.starts_with("grok-bot-export")
        && (lower.ends_with(".json") || lower.ends_with(".txt") || lower.ends_with(".md"))
}

pub fn extract_json_block(raw: &str) -> Result<Value, String> {
    if raw.len() > MAX_EXPORT_BYTES {
        return Err("Export exceeds the 4 MB limit.".into());
    }
    let trimmed = raw.trim();
    if let Ok(v) = serde_json::from_str::<Value>(trimmed) {
        return Ok(v);
    }
    // Extract first ```json ... ``` or ``` ... ``` block.
    if let Some(start) = trimmed.find("```") {
        let after = &trimmed[start + 3..];
        let body = after.split_once('\n').map(|(_, rest)| rest).unwrap_or(after);
        if let Some(end) = body.find("```") {
            let candidate = body[..end].trim();
            if let Ok(v) = serde_json::from_str::<Value>(candidate) {
                return Ok(v);
            }
        }
    }
    // Fallback: slice from first '{' to last '}'.
    if let (Some(a), Some(b)) = (trimmed.find('{'), trimmed.rfind('}'))
        && a < b
        && let Ok(v) = serde_json::from_str::<Value>(&trimmed[a..=b])
    {
        return Ok(v);
    }
    Err("Could not parse a Grok Bot JSON export. Paste the export prompt into your Grok Bot chat and bring back its JSON reply.".into())
}

fn slugify(name: &str) -> String {
    let mut out = String::new();
    let mut prev_dash = false;
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash && !out.is_empty() {
            out.push('-');
            prev_dash = true;
        }
    }
    out.trim_matches('-').to_string()
}

fn parse_grok_summary(val: &Value) -> Option<(String, String, usize, usize)> {
    let bot = val.get("bot").unwrap_or(val);
    let name = bot.get("name").and_then(Value::as_str)?.trim().to_string();
    if name.is_empty() {
        return None;
    }
    let role = bot
        .get("role")
        .or_else(|| bot.get("title"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let mems = val.get("memories").and_then(Value::as_array).map_or(0, Vec::len);
    let skills = val.get("skills").and_then(Value::as_array).map_or(0, Vec::len);
    Some((name, role, mems, skills))
}

async fn scan_grok_exports() -> Json<Value> {
    let mut downloads = Vec::new();
    if let Some(dir) = downloads_dir().filter(|d| d.is_dir())
        && let Ok(rd) = std::fs::read_dir(&dir)
    {
        for entry in rd.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if !is_grok_export_filename(&name) {
                continue;
            }
            let path = entry.path();
            let Ok(meta) = std::fs::metadata(&path) else { continue; };
            if !meta.is_file() || meta.len() as usize > MAX_EXPORT_BYTES {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(&path) else { continue; };
            let Ok(val) = extract_json_block(&text) else { continue; };
            if let Some((bot_name, role, memory_count, skill_count)) = parse_grok_summary(&val) {
                downloads.push(json!({
                    "file_name": name,
                    "bot_name": bot_name,
                    "role": role,
                    "memory_count": memory_count,
                    "skill_count": skill_count,
                }));
            }
        }
    }
    Json(json!({
        "prompt": GROK_EXPORT_PROMPT,
        "downloads": downloads,
    }))
}

#[derive(Deserialize)]
struct ImportGrokReq {
    file_name: Option<String>,
    json_text: Option<String>,
    team_id: Option<String>,
    engine_id: Option<String>,
}

fn read_download_export(file_name: &str) -> Result<String, String> {
    if !is_grok_export_filename(file_name) {
        return Err("Invalid export file name.".into());
    }
    let dir = downloads_dir().ok_or_else(|| "Downloads directory not found.".to_string())?;
    let path = dir.join(file_name);
    if !path.is_file() {
        return Err("Export file not found in Downloads.".into());
    }
    let meta = std::fs::metadata(&path).map_err(|e| e.to_string())?;
    if meta.len() as usize > MAX_EXPORT_BYTES {
        return Err("Export file exceeds 4 MB.".into());
    }
    std::fs::read_to_string(path).map_err(|e| e.to_string())
}

fn write_imported_memories(vault_dir: &Path, bot_name: &str, memories: &[Value]) -> usize {
    if memories.is_empty() {
        return 0;
    }
    let folder = vault_dir.join("Bots");
    if std::fs::create_dir_all(&folder).is_err() {
        return 0;
    }
    let safe = bot_name
        .chars()
        .filter(|c| c.is_alphanumeric() || *c == ' ' || *c == '-' || *c == '_')
        .collect::<String>()
        .trim()
        .to_string();
    if safe.is_empty() {
        return 0;
    }
    let note_path = folder.join(format!("{safe}.md"));
    let mut md = format!("# {bot_name} — Imported from Grok Bot\n\n");
    let mut count = 0;
    for item in memories {
        let title = item.get("title").and_then(Value::as_str).unwrap_or("Memory");
        let content = item
            .get("content")
            .or_else(|| item.get("text"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        if !content.is_empty() {
            md.push_str(&format!("## {title}\n\n{content}\n\n"));
            count += 1;
        }
    }
    if count > 0 && std::fs::write(&note_path, md).is_ok() {
        count
    } else {
        0
    }
}

async fn import_grok_bot(
    State(host): State<Arc<AssembledHost>>,
    Json(req): Json<ImportGrokReq>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let raw = if let Some(ref fname) = req.file_name
        && !fname.trim().is_empty()
    {
        read_download_export(fname.trim())
            .map_err(|e| (StatusCode::BAD_REQUEST, Json(json!({ "error": e }))))?
    } else if let Some(ref txt) = req.json_text
        && !txt.trim().is_empty()
    {
        txt.clone()
    } else {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Provide a Downloads export file or paste the Grok Bot JSON export." })),
        ));
    };

    let val = extract_json_block(&raw)
        .map_err(|e| (StatusCode::BAD_REQUEST, Json(json!({ "error": e }))))?;
    let bot_obj = val.get("bot").unwrap_or(&val);
    let name = bot_obj
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": "The export does not include a bot name." })),
            )
        })?
        .to_string();

    let base_slug = {
        let s = slugify(&name);
        if s.is_empty() { "grok-bot".into() } else { s }
    };
    let existing = host.chat_hub.list_bots().unwrap_or_default();
    let mut bot_id = base_slug.clone();
    let mut suffix = 2usize;
    while existing.iter().any(|b| b.bot_id == bot_id) {
        bot_id = format!("{base_slug}-{suffix}");
        suffix += 1;
    }

    let role = bot_obj
        .get("role")
        .or_else(|| bot_obj.get("title"))
        .and_then(Value::as_str)
        .unwrap_or("Imported from Grok Bot")
        .trim()
        .to_string();
    let instructions = bot_obj
        .get("instructions")
        .or_else(|| bot_obj.get("system_prompt"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let color = bot_obj
        .get("color")
        .and_then(Value::as_str)
        .unwrap_or("teal")
        .to_string();

    let profile = BotProfile {
        bot_id: bot_id.clone(),
        name: name.clone(),
        title: role,
        instructions,
        color,
        mark: "cat-head".into(),
        team_id: req.team_id.filter(|t| !t.trim().is_empty()),
        engine_id: req
            .engine_id
            .filter(|e| !e.trim().is_empty())
            .unwrap_or_else(|| "ollama".into()),
        model: None,
        effort: None,
        approval_mode: "default".into(),
        workspace_dir: None,
        extra_folders: Vec::new(),
        backups: Vec::new(),
        context_tokens: None,
        codex_access: true,
        picture: None,
        default_slot_id: None,
        source: "grok-bot".into(),
        v2_customized: true,
        updated_at: Utc::now(),
    };

    let saved = host
        .chat_hub
        .upsert_bot(profile)
        .map_err(|e| (StatusCode::BAD_REQUEST, Json(json!({ "error": e.to_string() }))))?;

    let memories = val
        .get("memories")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let memories_saved = host
        .bot_access
        .vault
        .as_deref()
        .map(|dir| write_imported_memories(dir, &name, &memories))
        .unwrap_or(0);

    host.publish("bots.changed", "chat-hub", json!({ "bot_id": saved.bot_id }));
    Ok(Json(json!({
        "ok": true,
        "bot": saved,
        "memories_saved": memories_saved,
    })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_fenced_grok_bot_export() {
        let reply = "Here you go:\n```json\n{\"format\":\"grok-bot-export\",\"version\":1,\"bot\":{\"name\":\"Nova\",\"role\":\"Researcher\",\"instructions\":\"Be concise.\"},\"memories\":[{\"title\":\"Goal\",\"content\":\"Track papers\"}]}\n```\n";
        let val = extract_json_block(reply).unwrap();
        let (name, role, mems, skills) = parse_grok_summary(&val).unwrap();
        assert_eq!(name, "Nova");
        assert_eq!(role, "Researcher");
        assert_eq!(mems, 1);
        assert_eq!(skills, 0);
    }
}
