//! Codex settings and Markdown Browser HTTP routes (`/rpc/v1/settings/codex`, `/rpc/v1/notes/*`).
//!
//! All Home Door routes sit behind `home_door::guard`. Read-only Markdown Browser routes are also
//! mounted on the paired-device Remote Door (behind bearer token verification), omitting local
//! absolute filesystem paths (`S3`).

use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::Arc;

use axum::extract::{Query, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use markdown_browser::BrowseError;
use memory_index::{CODEX_BANK, VAULT_BANK};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::assembly::AssembledHost;

type Host = State<Arc<AssembledHost>>;

const FILE_CSP: &str = "sandbox; default-src 'none'; img-src data:; style-src 'unsafe-inline'";

pub fn home() -> Router<Arc<AssembledHost>> {
    shared()
        .route("/rpc/v1/notes/vaults", get(list_vaults_home))
        .route("/rpc/v1/settings/codex", get(get_codex_settings).post(post_codex_settings))
        .route("/rpc/v1/settings/codex/open", post(open_codex_folder))
        .route("/rpc/v1/notes/open-folder", post(open_vault_folder))
}

pub fn remote() -> Router<Arc<AssembledHost>> {
    shared().route("/rpc/v1/notes/vaults", get(list_vaults_remote))
}

fn shared() -> Router<Arc<AssembledHost>> {
    Router::new()
        .route("/rpc/v1/notes/tree", get(notes_tree))
        .route("/rpc/v1/notes/note", get(notes_note))
        .route("/rpc/v1/notes/file", get(notes_file))
}

struct ErrResp(StatusCode, String);

impl IntoResponse for ErrResp {
    fn into_response(self) -> Response {
        (self.0, Json(json!({ "error": self.1 }))).into_response()
    }
}

impl From<BrowseError> for ErrResp {
    fn from(err: BrowseError) -> Self {
        match err {
            BrowseError::Refused(msg) => ErrResp(StatusCode::FORBIDDEN, msg),
            BrowseError::NotFound(_) => ErrResp(StatusCode::NOT_FOUND, "There is no such note or file.".into()),
            BrowseError::Io(e) => ErrResp(StatusCode::INTERNAL_SERVER_ERROR, format!("Could not read vault: {e}")),
        }
    }
}

async fn off_thread<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Result<T, ErrResp> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|_| ErrResp(StatusCode::INTERNAL_SERVER_ERROR, "Something went wrong inside Catbot.".into()))
}

fn allowed_vault_pinned(
    host: &AssembledHost,
    bank: &str,
) -> Result<markdown_browser::PinnedRoot, ErrResp> {
    if bank != CODEX_BANK && bank != VAULT_BANK {
        return Err(ErrResp(StatusCode::NOT_FOUND, "There is no such vault.".into()));
    }
    match host.verified_vault_pinned(bank) {
        Ok(Some(pinned)) => Ok(pinned),
        Ok(None) => Err(ErrResp(StatusCode::NOT_FOUND, "That vault is not set up.".into())),
        Err(msg) => {
            eprintln!("catbot: refusing browser access to bank '{bank}': {msg}");
            Err(ErrResp(StatusCode::FORBIDDEN, "Codex unavailable.".into()))
        }
    }
}

fn registered_codex_pinned(host: &AssembledHost) -> Option<markdown_browser::PinnedRoot> {
    match host.verified_codex_pinned() {
        Ok(opt) => opt,
        Err(msg) => {
            eprintln!("catbot: Codex root unavailable during browser resolution: {msg}");
            None
        }
    }
}

/// Bank-aware target resolution shared by `notes_note` and `notes_file` (`M2`, `M3`, `REQ-MDB-010`, `019`).
/// Only `catbot-memory` + `Codex/...` may cross into the registered Codex bank, and ONLY when
/// `<memory_root>/Codex` actually resolves to the pinned, verified Codex directory.
fn resolve_bank_target(
    host: &AssembledHost,
    bank: &str,
    path: &str,
) -> Result<(String, markdown_browser::PinnedRoot, String, Option<markdown_browser::PinnedRoot>), ErrResp> {
    let root = allowed_vault_pinned(host, bank)?;
    let reg_codex = registered_codex_pinned(host);

    if bank == VAULT_BANK && path.starts_with("Codex/") {
        let Some(codex_pinned) = reg_codex else {
            return Err(ErrResp(StatusCode::FORBIDDEN, "No Codex vault is active.".into()));
        };
        if let Some((_, inner)) =
            markdown_browser::safe_memory_codex_path_pinned(&root, Some(&codex_pinned), path)
        {
            return Ok((CODEX_BANK.to_string(), codex_pinned, inner, None));
        }
        // Check if the memory vault's Codex link itself is valid (then inner may just be missing vs escaped).
        if markdown_browser::verified_codex_link_target_pinned(&root, &codex_pinned).is_some()
            && let Some(inner) = path.strip_prefix("Codex/")
        {
            if !markdown_browser::is_safe_rel_syntax(inner) {
                return Err(ErrResp(StatusCode::FORBIDDEN, "Invalid path.".into()));
            }
            return Ok((CODEX_BANK.to_string(), codex_pinned, inner.to_string(), None));
        }
        return Err(ErrResp(
            StatusCode::FORBIDDEN,
            "Memory vault Codex link does not point to the active Codex.".into(),
        ));
    }

    let linked_codex = if bank == VAULT_BANK { reg_codex } else { None };
    Ok((bank.to_string(), root, path.to_string(), linked_codex))
}

fn open_dir_in_file_manager(dir: &std::path::Path) -> Result<(), ErrResp> {
    if !dir.is_dir() {
        return Err(ErrResp(StatusCode::NOT_FOUND, "That folder does not exist.".into()));
    }
    #[cfg(target_os = "linux")]
    let mut cmd = {
        let mut c = Command::new("xdg-open");
        c.arg(dir);
        c
    };
    #[cfg(target_os = "macos")]
    let mut cmd = {
        let mut c = Command::new("open");
        c.arg(dir);
        c
    };
    #[cfg(target_os = "windows")]
    let mut cmd = {
        let mut c = Command::new("explorer");
        c.arg(dir);
        c
    };
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    let mut cmd = {
        let mut c = Command::new("open");
        c.arg(dir);
        c
    };
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| ErrResp(StatusCode::INTERNAL_SERVER_ERROR, format!("Could not open folder: {e}")))?;
    Ok(())
}

// ---- Settings: Codex (`REQ-CXS-040`..`042`) ----

async fn get_codex_settings(State(host): Host) -> Json<Value> {
    let st = host.codex_status();
    Json(json!({
        "path": st.path.as_ref().map(|p| p.to_string_lossy().into_owned()),
        "source": st.source.as_str(),
        "source_label": st.source.label(),
    }))
}

#[derive(Deserialize)]
struct SetCodexBody {
    path: String,
}

async fn post_codex_settings(
    State(host): Host,
    Json(body): Json<SetCodexBody>,
) -> Result<Json<Value>, ErrResp> {
    let path = PathBuf::from(body.path);
    let st = off_thread(move || host.set_codex_folder(path))
        .await?
        .map_err(|msg| ErrResp(StatusCode::BAD_REQUEST, msg))?;
    Ok(Json(json!({
        "ok": true,
        "path": st.path.as_ref().map(|p| p.to_string_lossy().into_owned()),
        "source": st.source.as_str(),
        "source_label": st.source.label(),
    })))
}

async fn open_codex_folder(State(host): Host) -> Result<Json<Value>, ErrResp> {
    let dir = host
        .codex_status()
        .path
        .ok_or_else(|| ErrResp(StatusCode::NOT_FOUND, "No Codex folder is set.".into()))?;
    open_dir_in_file_manager(&dir)?;
    Ok(Json(json!({ "ok": true, "path": dir.to_string_lossy() })))
}

// ---- Markdown Browser (`REQ-MDB-002`..`021`) ----

async fn list_vaults_home(State(host): Host) -> Result<Json<Value>, ErrResp> {
    let vaults = off_thread(move || {
        let mut out = Vec::new();
        for (bank, label) in [(CODEX_BANK, "Codex"), (VAULT_BANK, "Memory")] {
            if let Ok(Some(pinned)) = host.verified_vault_pinned(bank) {
                out.push(json!({
                    "bank": bank,
                    "name": label,
                    "path": pinned.canonical_path.to_string_lossy(),
                }));
            }
        }
        out
    })
    .await?;
    Ok(Json(json!({ "vaults": vaults })))
}

/// Remote Door omits absolute local filesystem paths (`S3`).
async fn list_vaults_remote(State(host): Host) -> Result<Json<Value>, ErrResp> {
    let vaults = off_thread(move || {
        let mut out = Vec::new();
        for (bank, label) in [(CODEX_BANK, "Codex"), (VAULT_BANK, "Memory")] {
            if let Ok(Some(_)) = host.verified_vault_pinned(bank) {
                out.push(json!({
                    "bank": bank,
                    "name": label,
                }));
            }
        }
        out
    })
    .await?;
    Ok(Json(json!({ "vaults": vaults })))
}

#[derive(Deserialize)]
struct BankQuery {
    bank: String,
}

async fn notes_tree(State(host): Host, Query(q): Query<BankQuery>) -> Result<Json<Value>, ErrResp> {
    let bank = q.bank;
    let pinned = allowed_vault_pinned(&host, &bank)?;
    let entries = off_thread(move || markdown_browser::tree_pinned(&pinned)).await??;
    Ok(Json(json!({ "bank": bank, "entries": entries })))
}

#[derive(Deserialize)]
struct NoteQuery {
    bank: String,
    path: String,
}

async fn notes_note(State(host): Host, Query(q): Query<NoteQuery>) -> Result<Json<Value>, ErrResp> {
    let (effective_bank, pinned_root, effective_path, linked_codex) =
        resolve_bank_target(&host, &q.bank, &q.path)?;
    let path_for_read = effective_path.clone();
    let note = off_thread(move || {
        markdown_browser::note_pinned(&pinned_root, &path_for_read, linked_codex.as_ref())
    })
    .await??;
    Ok(Json(json!({
        "bank": effective_bank,
        "path": effective_path,
        "text": note.text,
        "properties": note.properties,
        "links": note.links,
        "images": note.images,
        "backlinks": note.backlinks,
    })))
}

async fn notes_file(State(host): Host, Query(q): Query<NoteQuery>) -> Result<Response, ErrResp> {
    let (_effective_bank, pinned_root, effective_path, _linked_codex) =
        resolve_bank_target(&host, &q.bank, &q.path)?;
    let (bytes, media_type) =
        off_thread(move || markdown_browser::file_pinned(&pinned_root, &effective_path)).await??;
    Ok((
        [
            (header::CONTENT_TYPE, media_type),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            (header::CONTENT_SECURITY_POLICY, FILE_CSP),
            (header::CACHE_CONTROL, "no-store"),
        ],
        bytes,
    )
        .into_response())
}

#[derive(Deserialize)]
struct OpenFolderBody {
    bank: String,
}

async fn open_vault_folder(
    State(host): Host,
    Json(body): Json<OpenFolderBody>,
) -> Result<Json<Value>, ErrResp> {
    let pinned = allowed_vault_pinned(&host, &body.bank)?;
    open_dir_in_file_manager(&pinned.canonical_path)?;
    Ok(Json(json!({ "ok": true, "bank": body.bank, "path": pinned.canonical_path.to_string_lossy() })))
}
