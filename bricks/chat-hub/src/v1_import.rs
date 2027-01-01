//! Reads bots, chats and files from Catbot V1. V1's database is opened read-only and never changed.

use std::path::{Path, PathBuf};

use chrono::Utc;
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::bots::{normalize_bot_color, normalize_bot_id, normalize_bot_mark};
use crate::{BotProfile, BotTeam, ChatHubError, FallbackEntry, FolderAccess, SqliteChatHub};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct V1ImportSummary {
    pub source_db: PathBuf,
    pub bots_imported: usize,
    pub teams_imported: usize,
    pub bot_ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct V1AttachmentInfo {
    pub v1_id: String,
    pub bot_id: String,
    pub name: String,
    pub resolved_path: PathBuf,
    pub mime: String,
    pub size_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct V1HistoryImportSummary {
    pub source_db: PathBuf,
    pub bots_imported: usize,
    pub threads_imported: usize,
    pub threads_skipped_existing: usize,
    pub messages_imported: usize,
    pub messages_skipped_existing: usize,
    pub attachments_found: usize,
    pub attachments_imported: usize,
}

impl SqliteChatHub {
    /// Safely imports bots from Catbot V1's SQLite database in strict read-only mode (never modifies V1).
    pub fn import_v1_bots(&self, v1_db_path: &Path) -> Result<V1ImportSummary, ChatHubError> {
        if !v1_db_path.exists() {
            return Err(ChatHubError::V1NotFound(v1_db_path.display().to_string()));
        }
        let conn = Connection::open_with_flags(
            v1_db_path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;

        let has_mark_col = column_exists(&conn, "bots", "mark");
        let has_engine_col = column_exists(&conn, "bots", "engine");
        let has_model_col = column_exists(&conn, "bots", "model");
        let has_effort_col = column_exists(&conn, "bots", "effort");
        let has_mode_col = column_exists(&conn, "bots", "mode");
        let has_codex_col = column_exists(&conn, "bots", "codex");
        let has_folder_col = column_exists(&conn, "bots", "folder");
        let has_read_folders_col = column_exists(&conn, "bots", "read_folders");

        let query = format!(
            "SELECT b.id, b.name, COALESCE(p.title, ''), COALESCE(b.instructions, ''),
                    COALESCE(b.color, 'teal'), {}, {}, {}, {}, {}, {}, {}, {}
             FROM bots b
             LEFT JOIN bot_profiles p ON p.bot_id = b.id
             WHERE p.archived_at IS NULL
             ORDER BY b.name COLLATE NOCASE ASC",
            if has_mark_col { "COALESCE(b.mark, 'cat-head')" } else { "'cat-head'" },
            if has_engine_col { "COALESCE(b.engine, 'claude')" } else { "'claude'" },
            if has_model_col { "b.model" } else { "NULL" },
            if has_effort_col { "b.effort" } else { "NULL" },
            if has_mode_col { "COALESCE(b.mode, 'default')" } else { "'default'" },
            if has_codex_col { "COALESCE(b.codex, 1)" } else { "1" },
            if has_folder_col { "b.folder" } else { "NULL" },
            if has_read_folders_col { "b.read_folders" } else { "NULL" },
        );
        let mut stmt = conn.prepare(&query)?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, String>(5)?,
                r.get::<_, String>(6)?,
                r.get::<_, Option<String>>(7)?,
                r.get::<_, Option<String>>(8)?,
                r.get::<_, String>(9)?,
                r.get::<_, i64>(10)?,
                r.get::<_, Option<String>>(11)?,
                r.get::<_, Option<String>>(12)?,
            ))
        })?;

        let has_settings = table_exists(&conn, "settings");
        let mut raw_to_slug = std::collections::HashMap::<String, String>::new();
        let mut imported_ids = Vec::new();
        for row in rows {
            let (
                raw_id,
                name,
                title,
                instructions,
                color,
                mark,
                engine_id,
                model,
                effort,
                approval_mode,
                codex_flag,
                workspace_dir,
                read_folders_raw,
            ) = row?;
            let slug = normalize_bot_id(&name, &raw_id);
            raw_to_slug.insert(raw_id.clone(), slug.clone());

            // Never overwrite a bot that the person already customized in V2!
            if let Ok(existing) = self.get_bot(&slug)
                && existing.v2_customized
            {
                imported_ids.push(slug);
                continue;
            }

            let extra_folders: Vec<FolderAccess> = read_folders_raw
                .as_deref()
                .and_then(|s| serde_json::from_str::<Vec<FolderAccess>>(s).ok())
                .unwrap_or_default();

            let backups: Vec<FallbackEntry> = if has_settings {
                conn.query_row(
                    "SELECT value FROM settings WHERE key = ?1",
                    params![format!("backups:{raw_id}")],
                    |r| r.get::<_, String>(0),
                )
                .optional()
                .ok()
                .flatten()
                .and_then(|s| serde_json::from_str::<Vec<FallbackEntry>>(&s).ok())
                .unwrap_or_default()
            } else {
                Vec::new()
            };

            let clean_color = normalize_bot_color(&color);
            let clean_mark = normalize_bot_mark(&mark);
            let clean_engine = if engine_id.trim().is_empty() {
                "claude".to_string()
            } else {
                engine_id.trim().to_ascii_lowercase()
            };
            self.upsert_bot(BotProfile {
                bot_id: slug.clone(),
                name,
                title,
                instructions,
                default_slot_id: None,
                color: clean_color,
                mark: clean_mark,
                team_id: None,
                engine_id: clean_engine,
                model: model.filter(|m| !m.trim().is_empty()),
                effort: effort.filter(|e| !e.trim().is_empty()),
                approval_mode: if approval_mode.trim().is_empty() {
                    "default".into()
                } else {
                    approval_mode
                },
                workspace_dir: workspace_dir.filter(|w| !w.trim().is_empty()),
                extra_folders,
                codex_access: codex_flag != 0,
                backups,
                v2_customized: false,
                context_tokens: None,
                picture: None,
                source: "v1-import".into(),
                updated_at: Utc::now(),
            })?;
            imported_ids.push(slug);
        }

        // Import V1 Teams (departments setting JSON + fallback channels) read-only.
        let mut teams_imported = 0usize;
        if table_exists(&conn, "settings")
            && let Ok(Some(raw_dept)) = conn
                .query_row(
                    "SELECT value FROM settings WHERE key = 'departments'",
                    [],
                    |r| r.get::<_, String>(0),
                )
                .optional()
            && let Ok(dept_json) = serde_json::from_str::<Value>(&raw_dept)
        {
            let palette = ["teal", "coral", "blue", "purple", "green", "cyan", "pink", "orange"];
            let mut name_to_tid = std::collections::HashMap::<String, String>::new();
            if let Some(list) = dept_json.get("list").and_then(|v| v.as_array()) {
                for (idx, item) in list.iter().enumerate() {
                    let Some(tname) = item.get("name").and_then(|v| v.as_str()) else {
                        continue;
                    };
                    let tid = normalize_bot_id(tname, &format!("team-{idx}"));
                    let chief_slug = item
                        .get("chief")
                        .and_then(|v| v.as_str())
                        .and_then(|raw| raw_to_slug.get(raw).cloned());
                    let instructions = item
                        .get("instructions")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    let color = palette[idx % palette.len()].to_string();
                    self.upsert_team(BotTeam {
                        team_id: tid.clone(),
                        name: tname.to_string(),
                        chief_bot_id: chief_slug,
                        color,
                        instructions,
                        sort_order: idx as i64,
                        members: Vec::new(),
                        updated_at: Utc::now(),
                    })?;
                    name_to_tid.insert(tname.to_string(), tid);
                    teams_imported += 1;
                }
            }
            if let Some(members) = dept_json.get("members").and_then(|v| v.as_object()) {
                for (raw_bot_id, team_name_val) in members {
                    if let (Some(bot_slug), Some(tname)) =
                        (raw_to_slug.get(raw_bot_id), team_name_val.as_str())
                        && let Some(tid) = name_to_tid.get(tname)
                    {
                        let _ = self.set_bot_team(bot_slug, Some(tid));
                    }
                }
            }
        }

        Ok(V1ImportSummary {
            source_db: v1_db_path.to_path_buf(),
            bots_imported: imported_ids.len(),
            teams_imported,
            bot_ids: imported_ids,
        })
    }

    /// Reads Catbot V1's Chief of Staff setting (`settings['chief']` -> `botId`) strictly
    /// read-only and resolves it to the normalized V2 bot slug.
    pub fn read_v1_chief_slug(v1_db_path: &Path) -> Option<String> {
        if !v1_db_path.is_file() {
            return None;
        }
        let conn = Connection::open_with_flags(
            v1_db_path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .ok()?;
        if !table_exists(&conn, "settings") || !table_exists(&conn, "bots") {
            return None;
        }
        let raw_chief: String = conn
            .query_row(
                "SELECT value FROM settings WHERE key = 'chief'",
                [],
                |r| r.get::<_, String>(0),
            )
            .optional()
            .ok()??;
        let parsed = serde_json::from_str::<Value>(&raw_chief).ok()?;
        let raw_bot_id = parsed
            .get("botId")
            .or_else(|| parsed.get("bot_id"))
            .and_then(|v| v.as_str())?
            .trim();
        if raw_bot_id.is_empty() {
            return None;
        }
        let name: String = conn
            .query_row(
                "SELECT name FROM bots WHERE id = ?1",
                params![raw_bot_id],
                |r| r.get::<_, String>(0),
            )
            .optional()
            .ok()??;
        Some(normalize_bot_id(&name, raw_bot_id))
    }

    /// Idempotently imports non-archived Catbot V1 bots, conversations, messages, and attachment
    /// files strictly in `SQLITE_OPEN_READ_ONLY` mode (never modifies V1's database or files).
    pub fn import_v1_history<F>(
        &self,
        v1_db_path: &Path,
        v1_data_dir: &Path,
        max_messages_per_thread: Option<usize>,
        mut on_attachment: F,
    ) -> Result<V1HistoryImportSummary, ChatHubError>
    where
        F: FnMut(&V1AttachmentInfo, &[u8]) -> Option<String>,
    {
        if !v1_db_path.exists() {
            return Err(ChatHubError::V1NotFound(v1_db_path.display().to_string()));
        }
        let bots_summary = self.import_v1_bots(v1_db_path)?;

        let v1 = Connection::open_with_flags(
            v1_db_path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;

        // Map V1 raw bot IDs to normalized V2 bot slugs.
        let mut raw_to_slug = std::collections::HashMap::<String, String>::new();
        {
            let mut stmt = v1.prepare(
                "SELECT b.id, b.name
                 FROM bots b
                 LEFT JOIN bot_profiles p ON p.bot_id = b.id
                 WHERE p.archived_at IS NULL",
            )?;
            let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
            for r in rows.flatten() {
                raw_to_slug.insert(r.0.clone(), normalize_bot_id(&r.1, &r.0));
            }
        }

        let mut threads_imported = 0usize;
        let mut threads_skipped_existing = 0usize;
        let mut messages_imported = 0usize;
        let mut messages_skipped_existing = 0usize;
        let mut attachments_found = 0usize;
        let mut attachments_imported = 0usize;

        // 1. Import conversations -> chat_threads (tracked in chat_v1_import_map for idempotency).
        let mut conv_map = std::collections::HashMap::<String, (Uuid, String)>::new();
        if table_exists(&v1, "conversations") {
            let mut stmt = v1.prepare(
                "SELECT id, bot_id, COALESCE(title, ''), COALESCE(created_at, ''), COALESCE(updated_at, '')
                 FROM conversations
                 WHERE archived_at IS NULL
                 ORDER BY updated_at DESC",
            )?;
            let convs: Vec<(String, String, String, String, String)> = stmt
                .query_map([], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, String>(4)?,
                    ))
                })?
                .flatten()
                .collect();

            for (v1_conv_id, raw_bot_id, title, created_at, updated_at) in convs {
                let Some(bot_slug) = raw_to_slug.get(&raw_bot_id).cloned() else {
                    continue;
                };
                let existing_v2: Option<String> = {
                    let guard = self.ledger.lock().unwrap();
                    guard
                        .connection()
                        .query_row(
                            "SELECT v2_id FROM chat_v1_import_map WHERE v1_kind = 'conversation' AND v1_id = ?1",
                            params![v1_conv_id],
                            |r| r.get(0),
                        )
                        .optional()?
                };

                if let Some(tid_s) = existing_v2
                    && let Ok(tid) = Uuid::parse_str(&tid_s)
                {
                    threads_skipped_existing += 1;
                    conv_map.insert(v1_conv_id, (tid, bot_slug));
                    continue;
                }

                let tid = Uuid::new_v4();
                let clean_title = if title.trim().is_empty() {
                    format!("V1 Chat ({})", v1_conv_id.chars().take(8).collect::<String>())
                } else {
                    title.trim().to_string()
                };
                let now_s = Utc::now().to_rfc3339();
                let c_ts = if created_at.trim().is_empty() { &now_s } else { &created_at };
                let u_ts = if updated_at.trim().is_empty() { c_ts } else { &updated_at };

                {
                    let guard = self.ledger.lock().unwrap();
                    let conn = guard.connection();
                    conn.execute(
                        "INSERT INTO chat_threads (thread_id, bot_id, title, created_at, updated_at)
                         VALUES (?1, ?2, ?3, ?4, ?5)",
                        params![tid.to_string(), bot_slug, clean_title, c_ts, u_ts],
                    )?;
                    conn.execute(
                        "INSERT INTO chat_v1_import_map (v1_kind, v1_id, v2_id, imported_at)
                         VALUES ('conversation', ?1, ?2, ?3)",
                        params![v1_conv_id, tid.to_string(), now_s],
                    )?;
                }
                threads_imported += 1;
                conv_map.insert(v1_conv_id, (tid, bot_slug));
            }
        }

        // 2. Import messages chronologically for each mapped conversation.
        if table_exists(&v1, "messages") {
            for (v1_conv_id, (v2_tid, bot_slug)) in &conv_map {
                let mut stmt = v1.prepare(
                    "SELECT id, COALESCE(role, 'user'), COALESCE(body, ''), COALESCE(at, '')
                     FROM messages
                     WHERE conversation_id = ?1
                     ORDER BY id ASC",
                )?;
                let mut rows: Vec<(i64, String, String, String)> = stmt
                    .query_map(params![v1_conv_id], |r| {
                        Ok((
                            r.get::<_, i64>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, String>(2)?,
                            r.get::<_, String>(3)?,
                        ))
                    })?
                    .flatten()
                    .collect();

                if let Some(cap) = max_messages_per_thread
                    && rows.len() > cap
                {
                    let start = rows.len() - cap;
                    rows = rows.split_off(start);
                }

                let mut guard = self.ledger.lock().unwrap();
                let tx = guard.connection_mut().transaction()?;
                // A chat the person deleted here stays deleted.
                let still_here: bool = tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM chat_threads WHERE thread_id = ?1)",
                    params![v2_tid.to_string()],
                    |r| r.get(0),
                )?;
                if !still_here {
                    continue;
                }
                let now_s = Utc::now().to_rfc3339();
                let mut pending_steps: Vec<serde_json::Value> = Vec::new();
                for (v1_msg_id, raw_role, body, at) in rows {
                    let key = v1_msg_id.to_string();
                    let already: bool = tx
                        .query_row(
                            "SELECT EXISTS(SELECT 1 FROM chat_v1_import_map WHERE v1_kind = 'message' AND v1_id = ?1)",
                            params![key],
                            |r| r.get(0),
                        )
                        .unwrap_or(false);
                    if already {
                        messages_skipped_existing += 1;
                        continue;
                    }
                    let role_lc = raw_role.to_ascii_lowercase();
                    if matches!(role_lc.as_str(), "tool" | "step" | "tool_use" | "tool_result" | "activity" | "action") {
                        let trimmed = body.trim();
                        let (tool_name, summary) = trimmed
                            .split_once(char::is_whitespace)
                            .unwrap_or(("tool", trimmed));
                        pending_steps.push(serde_json::json!({
                            "tool": tool_name,
                            "summary": summary.trim(),
                            "ok": true,
                            "output_preview": "",
                        }));
                        tx.execute(
                            "INSERT INTO chat_v1_import_map (v1_kind, v1_id, v2_id, imported_at)
                             VALUES ('message', ?1, 'folded-step', ?2)",
                            params![key, now_s],
                        )?;
                        continue;
                    }
                    let (role, sender) = match role_lc.as_str() {
                        "user" | "person" | "human" => ("user", "You".to_string()),
                        "system" => ("system", "System".to_string()),
                        _ => ("assistant", format!("@{bot_slug}")),
                    };
                    let trace_json = if role == "assistant" && !pending_steps.is_empty() {
                        let s = serde_json::to_string(&pending_steps).ok();
                        pending_steps.clear();
                        s
                    } else {
                        pending_steps.clear();
                        None
                    };
                    let ts = if at.trim().is_empty() { &now_s } else { &at };
                    tx.execute(
                        "INSERT INTO chat_messages
                         (thread_id, role, sender, content, slot_id, prompt_tokens, cached_tokens, completion_tokens, tool_trace_json, created_at)
                         VALUES (?1, ?2, ?3, ?4, 'v1-import', 0, 0, 0, ?5, ?6)",
                        params![v2_tid.to_string(), role, sender, body, trace_json, ts],
                    )?;
                    let inserted_id = tx.last_insert_rowid();
                    tx.execute(
                        "INSERT INTO chat_v1_import_map (v1_kind, v1_id, v2_id, imported_at)
                         VALUES ('message', ?1, ?2, ?3)",
                        params![key, inserted_id.to_string(), now_s],
                    )?;
                    messages_imported += 1;
                }
                tx.commit()?;
            }
        }

        // 3. Import attachments (read-only copy via callback into V2 Asset Bus).
        if table_exists(&v1, "attachments") {
            let mut stmt = v1.prepare(
                "SELECT id, COALESCE(bot_id, ''), COALESCE(name, 'attachment.bin'), COALESCE(path, ''), COALESCE(mime, 'application/octet-stream'), COALESCE(size, 0)
                 FROM attachments
                 ORDER BY created_at ASC",
            )?;
            let atts: Vec<(String, String, String, String, String, i64)> = stmt
                .query_map([], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, String>(4)?,
                        r.get::<_, i64>(5)?,
                    ))
                })?
                .flatten()
                .collect();

            let now_s = Utc::now().to_rfc3339();
            for (v1_att_id, raw_bot_id, name, rel_or_abs, mime, size) in atts {
                attachments_found += 1;
                let already: bool = {
                    let guard = self.ledger.lock().unwrap();
                    guard
                        .connection()
                        .query_row(
                            "SELECT EXISTS(SELECT 1 FROM chat_v1_import_map WHERE v1_kind = 'attachment' AND v1_id = ?1)",
                            params![v1_att_id],
                            |r| r.get(0),
                        )
                        .unwrap_or(false)
                };
                if already || rel_or_abs.trim().is_empty() {
                    continue;
                }
                let p = PathBuf::from(&rel_or_abs);
                let resolved = if p.is_absolute() {
                    p
                } else {
                    v1_data_dir.join(p)
                };
                // Skip oversized (> 25 MiB) or missing files safely.
                let Ok(meta) = std::fs::metadata(&resolved) else {
                    continue;
                };
                if !meta.is_file() || meta.len() > 100 * 1024 * 1024 {
                    continue;
                }
                let Ok(bytes) = std::fs::read(&resolved) else {
                    continue;
                };
                let bot_slug = raw_to_slug
                    .get(&raw_bot_id)
                    .cloned()
                    .unwrap_or_else(|| "v1-import".into());
                let info = V1AttachmentInfo {
                    v1_id: v1_att_id.clone(),
                    bot_id: bot_slug,
                    name,
                    resolved_path: resolved,
                    mime,
                    size_bytes: size.max(0) as u64,
                };
                if let Some(v2_asset_id) = on_attachment(&info, &bytes) {
                    let guard = self.ledger.lock().unwrap();
                    let _ = guard.connection().execute(
                        "INSERT OR IGNORE INTO chat_v1_import_map (v1_kind, v1_id, v2_id, imported_at)
                         VALUES ('attachment', ?1, ?2, ?3)",
                        params![v1_att_id, v2_asset_id, now_s],
                    );
                    attachments_imported += 1;
                }
            }
        }

        Ok(V1HistoryImportSummary {
            source_db: v1_db_path.to_path_buf(),
            bots_imported: bots_summary.bots_imported,
            threads_imported,
            threads_skipped_existing,
            messages_imported,
            messages_skipped_existing,
            attachments_found,
            attachments_imported,
        })
    }
}

fn column_exists(conn: &Connection, table: &str, col: &str) -> bool {
    let Ok(mut stmt) = conn.prepare(&format!("PRAGMA table_info({table})")) else {
        return false;
    };
    let Ok(rows) = stmt.query_map([], |r| r.get::<_, String>(1)) else {
        return false;
    };
    rows.flatten().any(|c| c.eq_ignore_ascii_case(col))
}

fn table_exists(conn: &Connection, name: &str) -> bool {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1)",
        params![name],
        |r| r.get::<_, i64>(0),
    )
    .map(|v| v != 0)
    .unwrap_or(false)
}
