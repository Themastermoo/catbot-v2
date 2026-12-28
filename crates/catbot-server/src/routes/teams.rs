//! Teams: make, change, order, delete, and who is in them. Adapters only.
//!
//! A deleted team also leaves its chat and its projects. Each of those bricks does its own part.

use std::sync::Arc;

use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use base64::Engine as _;
use catbot_foundation::FoundationEvent;
use chat_hub::{ChatHubError, TeamEdit};
use memory_index::{VAULT_BANK, vault};
use project_port::{OwnerRef, ProjectWorkspacePort};
use serde::Deserialize;
use serde_json::json;

use super::team::{Answer, Host, Refused};
use crate::assembly::AssembledHost;

/// Served at the home door.
pub fn home() -> Router<Arc<AssembledHost>> {
    Router::new()
        .route("/rpc/v1/teams", get(teams).post(save))
        .route("/rpc/v1/teams/{id}", delete(remove))
        .route("/rpc/v1/teams/{id}/members", post(place))
        .route("/rpc/v1/teams/{id}/note", get(team_note).post(ensure_team_note))
        .route("/rpc/v1/teams/{id}/files", get(list_team_files).post(upload_team_file))
        .route("/rpc/v1/teams/{id}/files/{name}", get(download_team_file).delete(delete_team_file))
        .route("/rpc/v1/team-order", put(order))
}

/// A paired device sees the teams. Only the home computer changes them.
pub fn remote() -> Router<Arc<AssembledHost>> {
    Router::new()
        .route("/rpc/v1/teams", get(teams))
        .route("/rpc/v1/teams/{id}/note", get(team_note))
        .route("/rpc/v1/teams/{id}/files", get(list_team_files).post(upload_team_file))
        .route("/rpc/v1/teams/{id}/files/{name}", get(download_team_file))
}

impl From<ChatHubError> for Refused {
    fn from(why: ChatHubError) -> Self {
        let status = match why {
            ChatHubError::UnknownTeam | ChatHubError::UnknownBot(_) => StatusCode::NOT_FOUND,
            ChatHubError::Refused(_) => StatusCode::BAD_REQUEST,
            _ => StatusCode::INTERNAL_SERVER_ERROR,
        };
        Self(status, why.to_string())
    }
}

/// The team chats follow at once, and every open page hears it.
pub(crate) fn changed(host: &AssembledHost) {
    if let Some(channels) = &host.team.channels {
        channels.sync_teams();
    }
    let bus = host.foundation.lock().unwrap().registry.event_bus().clone();
    bus.publish(FoundationEvent { topic: "teams.changed".into(), source_brick: "chat-hub".into(), payload: json!({}) });
}

async fn teams(State(host): Host) -> Answer {
    Ok(Json(json!({ "teams": host.chat_hub.list_teams()? })))
}

fn refresh_vault(host: &AssembledHost) {
    if let Some(dir) = host.bot_access.vault.as_deref().filter(|v| v.is_dir()) {
        let _ = host.memory_index.refresh(VAULT_BANK, dir);
    }
}

async fn save(State(host): Host, Json(edit): Json<TeamEdit>) -> Answer {
    let before = if edit.team_id.is_empty() {
        None
    } else {
        host.chat_hub.list_teams()?.into_iter().find(|t| t.team_id == edit.team_id).map(|t| t.name)
    };
    let team = host.chat_hub.save_team(edit)?;
    if let Some(old_name) = before.filter(|old| old != &team.name)
        && let Err(err) = host.bot_access.team_renamed(&old_name, &team.name)
    {
        eprintln!("catbot: {err}");
        return Err(Refused(StatusCode::INTERNAL_SERVER_ERROR, err));
    }
    let _ = host.bot_access.ensure_team_note(&team.name, &team.instructions);
    refresh_vault(&host);
    changed(&host);
    Ok(Json(json!({ "team": team })))
}

async fn team_note(State(host): Host, Path(team_id): Path<String>) -> Answer {
    let team = host
        .chat_hub
        .list_teams()?
        .into_iter()
        .find(|t| t.team_id == team_id)
        .ok_or(ChatHubError::UnknownTeam)?;
    let path = vault::team_note(&team.name);
    let exists = host
        .bot_access
        .vault
        .as_deref()
        .is_some_and(|dir| dir.join(&path).is_file());
    if !exists {
        return Err(Refused(StatusCode::NOT_FOUND, "This team does not have a note yet.".into()));
    }
    Ok(Json(json!({ "bank": VAULT_BANK, "path": path, "team_id": team.team_id, "name": team.name })))
}

async fn ensure_team_note(State(host): Host, Path(team_id): Path<String>) -> Answer {
    let team = host
        .chat_hub
        .list_teams()?
        .into_iter()
        .find(|t| t.team_id == team_id)
        .ok_or(ChatHubError::UnknownTeam)?;
    let path = host
        .bot_access
        .ensure_team_note(&team.name, &team.instructions)
        .map_err(|why| Refused(StatusCode::SERVICE_UNAVAILABLE, why))?;
    refresh_vault(&host);
    Ok(Json(json!({ "bank": VAULT_BANK, "path": path, "team_id": team.team_id, "name": team.name })))
}

#[derive(Deserialize)]
struct Order {
    team_ids: Vec<String>,
}

async fn order(State(host): Host, Json(body): Json<Order>) -> Answer {
    let teams = host.chat_hub.order_teams(&body.team_ids)?;
    changed(&host);
    Ok(Json(json!({ "teams": teams })))
}

#[derive(Deserialize)]
struct Place {
    bot_id: String,
    #[serde(default = "yes")]
    assigned: bool,
}

fn yes() -> bool {
    true
}

async fn place(State(host): Host, Path(team_id): Path<String>, Json(body): Json<Place>) -> Answer {
    host.chat_hub.get_bot(&body.bot_id)?;
    host.chat_hub.set_bot_team(&body.bot_id, body.assigned.then_some(team_id.as_str()))?;
    changed(&host);
    Ok(Json(json!({ "ok": true, "team_id": team_id, "bot_id": body.bot_id, "assigned": body.assigned })))
}

/// Its bots, their chats and the words of the team chat stay.
async fn remove(State(host): Host, Path(team_id): Path<String>) -> Answer {
    let team = host.chat_hub.delete_team(&team_id)?;
    let owner = OwnerRef::Team(team_id);
    // The team is gone already: a project that fails here must not say that it is still there.
    let mut left = Vec::new();
    for project in host.project_hub.list_projects().unwrap_or_default() {
        if project.owners.contains(&owner) {
            match host.project_hub.set_owner(project.project_id, owner.clone(), false) {
                Ok(_) => left.push(project.name),
                Err(e) => eprintln!("teams: {} still lists a deleted team: {e}", project.name),
            }
        }
    }
    changed(&host);
    Ok(Json(json!({ "ok": true, "team": team, "projects": left })))
}

const MAX_TEAM_FILE_BYTES: usize = 10 * 1024 * 1024;

fn valid_team_filename(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 120
        && !name.starts_with('.')
        && !name.contains('/')
        && !name.contains('\\')
        && !name.contains("..")
        && !name.contains('\0')
}

fn team_files_dir(host: &AssembledHost, team_id: &str) -> Result<std::path::PathBuf, Refused> {
    let exists = host
        .chat_hub
        .list_teams()
        .map_err(Refused::from)?
        .into_iter()
        .any(|t| t.team_id == team_id);
    if !exists {
        return Err(Refused::from(ChatHubError::UnknownTeam));
    }
    let safe_id: String = team_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect();
    if safe_id.is_empty() {
        return Err(Refused(StatusCode::BAD_REQUEST, "Invalid team id.".into()));
    }
    Ok(host.home_dir.join("teams").join(safe_id).join("files"))
}

async fn list_team_files(State(host): Host, Path(team_id): Path<String>) -> Answer {
    let dir = team_files_dir(&host, &team_id)?;
    let mut files = Vec::new();
    if dir.is_dir()
        && let Ok(rd) = std::fs::read_dir(&dir)
    {
        for entry in rd.flatten() {
            let Ok(meta) = entry.metadata() else { continue; };
            if !meta.is_file() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().to_string();
            let modified_at = meta
                .modified()
                .ok()
                .map(|t| chrono::DateTime::<chrono::Utc>::from(t).to_rfc3339())
                .unwrap_or_default();
            files.push(json!({
                "name": name,
                "bytes": meta.len(),
                "modified_at": modified_at,
            }));
        }
    }
    files.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
    Ok(Json(json!({ "team_id": team_id, "files": files })))
}

#[derive(Deserialize)]
struct UploadTeamFile {
    name: String,
    content_base64: Option<String>,
    text: Option<String>,
}

async fn upload_team_file(
    State(host): Host,
    Path(team_id): Path<String>,
    Json(body): Json<UploadTeamFile>,
) -> Answer {
    let name = body.name.trim();
    if !valid_team_filename(name) {
        return Err(Refused(StatusCode::BAD_REQUEST, "Invalid file name.".into()));
    }
    let bytes = if let Some(b64) = body.content_base64 {
        base64::engine::general_purpose::STANDARD
            .decode(b64.trim())
            .map_err(|_| Refused(StatusCode::BAD_REQUEST, "Invalid base64 content.".into()))?
    } else if let Some(txt) = body.text {
        txt.into_bytes()
    } else {
        return Err(Refused(StatusCode::BAD_REQUEST, "Provide file content.".into()));
    };
    if bytes.len() > MAX_TEAM_FILE_BYTES {
        return Err(Refused(StatusCode::PAYLOAD_TOO_LARGE, "Team files are capped at 10 MB.".into()));
    }
    let dir = team_files_dir(&host, &team_id)?;
    std::fs::create_dir_all(&dir)
        .map_err(|e| Refused(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    std::fs::write(dir.join(name), &bytes)
        .map_err(|e| Refused(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(json!({ "ok": true, "name": name, "bytes": bytes.len() })))
}

async fn download_team_file(
    State(host): Host,
    Path((team_id, name)): Path<(String, String)>,
) -> Response {
    if !valid_team_filename(&name) {
        return (StatusCode::BAD_REQUEST, "Invalid file name.").into_response();
    }
    let Ok(dir) = team_files_dir(&host, &team_id) else {
        return (StatusCode::NOT_FOUND, "Unknown team.").into_response();
    };
    let path = dir.join(&name);
    let Ok(bytes) = std::fs::read(&path) else {
        return (StatusCode::NOT_FOUND, "File not found.").into_response();
    };
    let mut res = Response::new(Body::from(bytes));
    res.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/octet-stream"),
    );
    if let Ok(v) = HeaderValue::from_str(&format!("attachment; filename=\"{name}\"")) {
        res.headers_mut().insert(header::CONTENT_DISPOSITION, v);
    }
    res
}

async fn delete_team_file(
    State(host): Host,
    Path((team_id, name)): Path<(String, String)>,
) -> Answer {
    if !valid_team_filename(&name) {
        return Err(Refused(StatusCode::BAD_REQUEST, "Invalid file name.".into()));
    }
    let dir = team_files_dir(&host, &team_id)?;
    let path = dir.join(&name);
    if path.is_file() {
        std::fs::remove_file(path)
            .map_err(|e| Refused(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    }
    Ok(Json(json!({ "ok": true, "deleted": name })))
}
