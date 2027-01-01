//! Turns, questions, chats and attachments. Adapters only: each handler reads the request, calls a brick, and answers.

use std::sync::Arc;

use approval_desk::AnswerError;
use asset_bus::AssetKind;
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Path, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, patch, post, put};
use axum::{Json, Router};
use chat_hub::{ChatHubError, NewTurn, ThreadPatch};
use serde::Deserialize;
use serde_json::{Value, json};
use tool_shelf::DoorAnswer;
use turn_port::{ApprovalAnswer, TurnError};
use uuid::Uuid;

use crate::assembly::AssembledHost;
use crate::chat_link::DOOR_PATH;

type Host = State<Arc<AssembledHost>>;

/// The largest file taken.
const MOST_UPLOAD: usize = 100 * 1024 * 1024;

/// Served at the home door.
pub fn home() -> Router<Arc<AssembledHost>> {
    shared()
        // The person's notes, bots' private ones too, and the bots' own door: this computer only.
        .route("/rpc/v1/memory/reindex", post(reindex))
        .route("/rpc/v1/memory/note", get(note))
        .route(DOOR_PATH, post(tools_door))
}

/// Served to paired devices too, behind their key. Leave out what only the home computer may do.
pub fn remote() -> Router<Arc<AssembledHost>> {
    shared()
}

fn shared() -> Router<Arc<AssembledHost>> {
    Router::new()
        .route("/rpc/v1/turns", get(turns).post(new_turn))
        .route("/rpc/v1/turns/{id}/stop", post(stop_turn))
        .route("/rpc/v1/turns/{id}/steer", post(steer_turn))
        .route("/rpc/v1/asks", get(asks))
        .route("/rpc/v1/asks/{id}/answer", post(answer_ask))
        .route("/rpc/v1/threads/{id}", patch(patch_thread).delete(delete_thread))
        .route("/rpc/v1/threads/{id}/continue", post(continue_thread))
        .route("/rpc/v1/threads/{id}/branch", post(branch_thread))
        .route("/rpc/v1/threads/{id}/context", get(context))
        .route("/rpc/v1/threads/{id}/compact", post(compact))
        .route("/rpc/v1/threads/{id}/draft", put(draft))
        .route("/rpc/v1/threads/{id}/checkpoints", get(checkpoints))
        .route("/rpc/v1/threads/{id}/checkpoints/{checkpoint}/patch", get(checkpoint_patch))
        .route("/rpc/v1/threads/{id}/checkpoints/{checkpoint}/undo", post(undo_checkpoint))
        .route("/rpc/v1/threads/{id}/checkpoints/{checkpoint}/redo", post(redo_checkpoint))
        .route("/rpc/v1/threads/{id}/undo", post(undo_last))
        .route("/rpc/v1/messages/{id}/react", post(react))
        .route("/rpc/v1/chats/search", get(search))
        .route("/rpc/v1/assets/upload", post(upload).layer(DefaultBodyLimit::max(MOST_UPLOAD)))
        .route("/rpc/v1/chat/send", post(send_and_wait))
        .route("/rpc/v1/chat/stop", post(stop_bot))
}

/// `{ "error": "words for the person" }`.
struct Wrong(StatusCode, String);

impl IntoResponse for Wrong {
    fn into_response(self) -> Response {
        (self.0, Json(json!({ "error": self.1 }))).into_response()
    }
}

impl From<ChatHubError> for Wrong {
    fn from(e: ChatHubError) -> Self {
        match e {
            ChatHubError::UnknownBot(_) => Wrong(StatusCode::NOT_FOUND, "There is no such bot.".into()),
            ChatHubError::UnknownThread(_) => Wrong(StatusCode::NOT_FOUND, "There is no such chat.".into()),
            ChatHubError::UnknownMessage => Wrong(StatusCode::NOT_FOUND, e.to_string()),
            ChatHubError::Refused(words) => Wrong(StatusCode::CONFLICT, words),
            other => {
                eprintln!("catbot: {other}");
                Wrong(StatusCode::INTERNAL_SERVER_ERROR, "Catbot could not read or save this. Try again.".into())
            }
        }
    }
}

type Answer = Result<Json<Value>, Wrong>;

fn bad(words: &str) -> Wrong {
    Wrong(StatusCode::BAD_REQUEST, words.into())
}

/// Work that waits for the disk or git, off the async threads.
async fn off_thread<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Result<T, Wrong> {
    tokio::task::spawn_blocking(work).await.map_err(|_| Wrong(StatusCode::INTERNAL_SERVER_ERROR, "Something went wrong inside Catbot.".into()))
}

fn changed(host: &AssembledHost, thread_id: Uuid, bot_id: &str) {
    host.publish("thread.changed", "chat-hub", json!({ "thread_id": thread_id, "bot_id": bot_id }));
}

// ---- turns and questions ----

#[derive(Deserialize)]
struct TurnBody {
    bot_id: String,
    thread_id: Option<Uuid>,
    #[serde(default)]
    text: String,
    #[serde(default)]
    attachments: Vec<Uuid>,
    engine_id: Option<String>,
    model: Option<String>,
    /// The older name for engine and model: `ollama:<model>`.
    slot_id: Option<String>,
}

impl TurnBody {
    fn turn(self) -> NewTurn {
        let slot = self.slot_id.as_deref().and_then(|s| s.strip_prefix("ollama:")).map(str::to_string);
        let (engine_id, model) = match (self.engine_id, self.model, slot) {
            (None, None, Some(model)) => (Some("ollama".into()), Some(model)),
            (engine, model, _) => (engine, model),
        };
        NewTurn { turn_id: None, bot_id: self.bot_id, thread_id: self.thread_id, text: self.text, attachments: self.attachments, engine_id, model }
    }
}

async fn new_turn(headers: HeaderMap, State(host): Host, Json(body): Json<TurnBody>) -> Answer {
    once(&host, &headers, async { Ok(Json(json!(host.turn_runner.submit(body.turn())?))) }).await
}

async fn turns(State(host): Host) -> Answer {
    Ok(Json(json!({ "turns": host.turn_runner.turns()? })))
}

async fn stop_turn(State(host): Host, Path(id): Path<Uuid>) -> Answer {
    match host.turn_runner.stop(id) {
        true => Ok(Json(json!({ "ok": true }))),
        false => Err(Wrong(StatusCode::NOT_FOUND, "That turn is over.".into())),
    }
}

#[derive(Deserialize)]
struct TextBody {
    text: String,
}

async fn steer_turn(State(host): Host, Path(id): Path<Uuid>, Json(body): Json<TextBody>) -> Answer {
    Ok(Json(json!({ "steered": host.turn_runner.steer(id, &body.text).await? })))
}

async fn continue_thread(State(host): Host, Path(id): Path<Uuid>) -> Answer {
    Ok(Json(json!(host.turn_runner.continue_thread(id)?)))
}

async fn asks(State(host): Host) -> Json<Value> {
    Json(json!({ "asks": host.approval_desk.open() }))
}

async fn answer_ask(State(host): Host, Path(id): Path<Uuid>, Json(answer): Json<ApprovalAnswer>) -> Answer {
    match host.approval_desk.answer(id, answer) {
        Ok(()) => Ok(Json(json!({ "ok": true }))),
        Err(e @ AnswerError::Gone) => Err(Wrong(StatusCode::NOT_FOUND, e.to_string())),
        Err(e @ AnswerError::WrongKind) => Err(bad(&e.to_string())),
    }
}

/// A paired device that sends the same request again, because the answer got lost on its way,
/// gets the first answer, and the bot is not asked twice.
async fn once(host: &Arc<AssembledHost>, headers: &HeaderMap, work: impl Future<Output = Answer>) -> Answer {
    let device = crate::check_origin_or_remote(headers, host).map_err(|s| Wrong(s, "This device may not do that.".into()))?;
    let Some((device, id)) = device.zip(crate::parse_operation_id(headers)) else { return work.await };
    if let Ok(Some(before)) = host.remote_door.deduplicate_operation(id, device.device_id, "") {
        return serde_json::from_str(&before).map(Json).map_err(|_| Wrong(StatusCode::CONFLICT, "The bot is still working on that message.".into()));
    }
    let answer = work.await;
    host.remote_door.finish_operation(id, answer.as_ref().ok().map(|a| a.0.to_string()).as_deref());
    answer
}

/// The older way: answers when the turn is done. It goes on when the caller hangs up.
async fn send_and_wait(headers: HeaderMap, State(host): Host, Json(body): Json<TurnBody>) -> Answer {
    // In a task of its own, so the answer is kept for a device that hung up.
    let work = tokio::spawn(async move {
        let turn = body.turn();
        let bot_id = turn.bot_id.clone();
        once(&host, &headers, async {
            let (outcome, reply) = host.turn_runner.send_and_wait(turn).await.map_err(|e| match e {
                TurnError::UnknownBot(_) | TurnError::UnknownThread(_) => Wrong(StatusCode::NOT_FOUND, e.to_string()),
                e => Wrong(StatusCode::BAD_GATEWAY, e.to_string()),
            })?;
            Ok(Json(json!({ "outcome": {
                "thread_id": outcome.thread_id, "bot_id": bot_id, "slot_id": reply.slot_id,
                "tool_trace": reply.tool_trace, "reply": reply, "pending_approval": null,
            } })))
        })
        .await
    });
    work.await.unwrap_or_else(|_| Err(Wrong(StatusCode::INTERNAL_SERVER_ERROR, "Something went wrong inside Catbot.".into())))
}

#[derive(Deserialize)]
struct StopBody {
    bot_id: String,
    thread_id: Option<Uuid>,
}

async fn stop_bot(State(host): Host, Json(body): Json<StopBody>) -> Answer {
    let stopped = match body.thread_id {
        Some(thread) => {
            let turns = host.turn_runner.turns()?;
            turns.iter().any(|t| t.thread_id == thread && t.state == "running" && host.turn_runner.stop(t.turn_id))
        }
        None => host.turn_runner.stop_bot(&body.bot_id) > 0,
    };
    Ok(Json(json!({ "ok": true, "bot_id": body.bot_id, "stopped": stopped })))
}

// ---- chats ----

async fn patch_thread(State(host): Host, Path(id): Path<Uuid>, Json(body): Json<ThreadPatch>) -> Answer {
    let thread = host.chat_hub.patch_thread(id, &body)?;
    changed(&host, id, &thread.bot_id);
    Ok(Json(json!({ "thread": thread })))
}

async fn delete_thread(State(host): Host, Path(id): Path<Uuid>) -> Answer {
    let thread = host.chat_hub.get_thread(id)?;
    if host.turn_runner.busy(id) {
        return Err(Wrong(StatusCode::CONFLICT, "The bot is working in this chat. Stop it first.".into()));
    }
    host.chat_hub.delete_thread(id)?;
    changed(&host, id, &thread.bot_id);
    Ok(Json(json!({ "ok": true })))
}

#[derive(Deserialize)]
struct BranchBody {
    message_id: i64,
}

async fn branch_thread(State(host): Host, Path(id): Path<Uuid>, Json(body): Json<BranchBody>) -> Answer {
    let thread = host.chat_hub.branch_thread(id, body.message_id)?;
    changed(&host, thread.thread_id, &thread.bot_id);
    Ok(Json(json!({ "thread": thread })))
}

async fn context(State(host): Host, Path(id): Path<Uuid>) -> Answer {
    Ok(Json(json!(off_thread(move || host.turn_runner.context(id)).await??)))
}

async fn compact(State(host): Host, Path(id): Path<Uuid>) -> Answer {
    host.turn_runner.compact(id)?;
    Ok(Json(json!({ "compacting": true })))
}

async fn draft(State(host): Host, Path(id): Path<Uuid>, Json(body): Json<TextBody>) -> Answer {
    host.chat_hub.set_draft(id, &body.text)?;
    let thread = host.chat_hub.get_thread(id)?;
    changed(&host, id, &thread.bot_id);
    Ok(Json(json!({ "ok": true })))
}

#[derive(Deserialize)]
struct ReactBody {
    emoji: String,
}

async fn react(State(host): Host, Path(id): Path<i64>, Json(body): Json<ReactBody>) -> Answer {
    let message = host.chat_hub.react(id, &body.emoji)?;
    let thread = host.chat_hub.get_thread(message.thread_id)?;
    changed(&host, thread.thread_id, &thread.bot_id);
    Ok(Json(json!({ "message": message })))
}

#[derive(Deserialize)]
struct SearchQuery {
    q: String,
    limit: Option<usize>,
}

async fn search(State(host): Host, Query(query): Query<SearchQuery>) -> Answer {
    let hits = off_thread(move || host.chat_hub.search_chats(&query.q, query.limit.unwrap_or(50).clamp(1, 200))).await??;
    Ok(Json(json!({ "hits": hits })))
}

// ---- what a turn changed ----

async fn checkpoints(State(host): Host, Path(id): Path<Uuid>) -> Answer {
    Ok(Json(json!({ "checkpoints": host.chat_hub.list_checkpoints(id)? })))
}

async fn checkpoint_patch(State(host): Host, Path((id, checkpoint)): Path<(Uuid, i64)>) -> Answer {
    let store = host.home_dir.join("checkpoints");
    let patch = off_thread(move || host.chat_hub.checkpoint_patch(id, checkpoint, &store)).await??;
    Ok(Json(json!({ "patch": patch })))
}

enum Turned {
    UndoLast,
    Undo(i64),
    Redo(i64),
}

async fn turn_back(host: Arc<AssembledHost>, id: Uuid, what: Turned) -> Answer {
    let bot_id = host.chat_hub.get_thread(id)?.bot_id;
    // The bot's chats share its folder, so none of them may be writing there.
    if host.turn_runner.bot_busy(&bot_id) {
        return Err(Wrong(StatusCode::CONFLICT, "Wait for the bot to finish first.".into()));
    }
    let (hub, store) = (host.chat_hub.clone(), host.home_dir.join("checkpoints"));
    let done = off_thread(move || match what {
        Turned::UndoLast => hub.undo_last_checkpoint(id, &store),
        Turned::Undo(checkpoint) => hub.undo_checkpoint(id, checkpoint, &store),
        Turned::Redo(checkpoint) => hub.redo_checkpoint(id, checkpoint, &store),
    })
    .await??;
    changed(&host, id, &bot_id);
    Ok(Json(json!({ "restored": done.checkpoint, "files": done.files, "kept": done.kept })))
}

async fn undo_last(State(host): Host, Path(id): Path<Uuid>) -> Answer {
    turn_back(host, id, Turned::UndoLast).await
}

async fn undo_checkpoint(State(host): Host, Path((id, checkpoint)): Path<(Uuid, i64)>) -> Answer {
    turn_back(host, id, Turned::Undo(checkpoint)).await
}

async fn redo_checkpoint(State(host): Host, Path((id, checkpoint)): Path<(Uuid, i64)>) -> Answer {
    turn_back(host, id, Turned::Redo(checkpoint)).await
}

// ---- files ----

async fn upload(State(host): Host, headers: HeaderMap, body: Bytes) -> Answer {
    if body.is_empty() {
        return Err(bad("This file is empty."));
    }
    let given = headers.get("x-file-name").map(|v| percent_decoded(v.as_bytes())).unwrap_or_default();
    let name = safe_name(&given);
    let mime = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(|m| m.split(';').next().unwrap_or_default().trim().to_lowercase())
        .filter(|m| m.contains('/') && m != "application/octet-stream" && m.len() < 100)
        .unwrap_or_else(|| mime_of(&name).into());
    let kind = match mime.split('/').next().unwrap_or_default() {
        "image" => AssetKind::Image,
        "audio" => AssetKind::Audio,
        "video" => AssetKind::Video,
        _ => AssetKind::Document,
    };
    let host_for_store = host.clone();
    let asset = off_thread(move || host_for_store.connector_host.store_asset_bytes("chat".into(), kind, name, mime, &body, None))
        .await?
        .map_err(|e| Wrong(StatusCode::INTERNAL_SERVER_ERROR, format!("The file could not be kept: {e}")))?;
    host.publish(
        "assets.changed",
        "chat",
        json!({ "asset_id": asset.asset_id, "filename": asset.filename, "mime_type": asset.mime_type }),
    );
    Ok(Json(json!({ "asset": asset })))
}

/// A name with no folder in it and nothing that a file system trips on.
fn safe_name(given: &str) -> String {
    let base = given.rsplit(['/', '\\']).next().unwrap_or_default();
    let clean: String = base.chars().map(|c| if "<>:\"|?*".contains(c) || c.is_control() { '-' } else { c }).collect();
    let mut clean = clean.trim().trim_start_matches('.').trim().to_string();
    while clean.contains("..") {
        clean = clean.replace("..", ".");
    }
    // Keeps the ending of a long name; the Asset Bus takes 180 bytes.
    while clean.len() > 150 {
        let middle = clean.char_indices().nth(clean.chars().count() / 2).map(|(at, _)| at).unwrap_or(0);
        clean.remove(middle);
    }
    if clean.is_empty() { "file".into() } else { clean }
}

fn percent_decoded(value: &[u8]) -> String {
    let mut out = Vec::with_capacity(value.len());
    let mut rest = value;
    while let Some((&first, after)) = rest.split_first() {
        let hex = (first == b'%').then(|| after.get(..2)).flatten().and_then(|h| std::str::from_utf8(h).ok()).and_then(|h| u8::from_str_radix(h, 16).ok());
        match hex {
            Some(byte) => {
                out.push(byte);
                rest = &after[2..];
            }
            None => {
                out.push(first);
                rest = after;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn mime_of(name: &str) -> &'static str {
    match name.rsplit('.').next().unwrap_or_default().to_lowercase().as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "pdf" => "application/pdf",
        "txt" | "md" | "csv" | "log" => "text/plain",
        _ => "application/octet-stream",
    }
}

// ---- notes ----

async fn reindex(State(host): Host) -> Answer {
    let looked = off_thread(move || host.memory_index.refresh_all())
        .await?
        .map_err(|_| Wrong(StatusCode::INTERNAL_SERVER_ERROR, "The notes could not be read.".into()))?;
    let banks: Vec<Value> = looked
        .into_iter()
        .map(|(bank, found)| match found {
            Ok(found) => json!({ "bank": bank, "notes": found.notes, "changed": found.changed, "removed": found.removed }),
            Err(why) => json!({ "bank": bank, "error": why }),
        })
        .collect();
    Ok(Json(json!({ "banks": banks })))
}

#[derive(Deserialize)]
struct NoteQuery {
    bank: String,
    path: String,
}

async fn note(State(host): Host, Query(query): Query<NoteQuery>) -> Answer {
    let (bank, path) = (query.bank.clone(), query.path.clone());
    let text = off_thread(move || host.memory_index.read_note(None, &query.bank, &query.path))
        .await?
        .map_err(|_| Wrong(StatusCode::NOT_FOUND, "There is no such note.".into()))?;
    Ok(Json(json!({ "bank": bank, "path": path, "text": text })))
}

// ---- the bots' door ----

/// MCP over HTTP for account programs, with a turn's key.
async fn tools_door(State(host): Host, headers: HeaderMap, Json(message): Json<Value>) -> Response {
    let key = headers.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()).and_then(|v| v.strip_prefix("Bearer ")).unwrap_or_default().trim();
    match host.tool_door.answer(key, &message).await {
        DoorAnswer::Json(answer) => Json(answer).into_response(),
        DoorAnswer::Accepted => StatusCode::ACCEPTED.into_response(),
        DoorAnswer::NoKey => (StatusCode::UNAUTHORIZED, Json(json!({ "error": "This key is not good, or its turn is over." }))).into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_name_is_made_safe() {
        for (given, name) in [
            ("../../etc/passwd", "passwd"), ("C:\\x\\cat.png", "cat.png"), (".bashrc", "bashrc"), ("a..b.txt", "a.b.txt"), ("", "file"), ("..", "file"),
            ("caf%C3%A9 1.txt", "café 1.txt"), ("50%", "50%"),
        ] {
            assert_eq!(safe_name(&percent_decoded(given.as_bytes())), name, "{given}");
        }
        let long = safe_name(&format!("{}.png", "é".repeat(200)));
        assert!(long.len() <= 150 && long.ends_with(".png") && asset_bus::validate_filename(&long).is_ok());
    }
}
