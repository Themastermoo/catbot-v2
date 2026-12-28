//! Teams: make, change, order, delete, and who is in them. Adapters only.
//!
//! A deleted team also leaves its chat and its projects. Each of those bricks does its own part.

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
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
        .route("/rpc/v1/team-order", put(order))
}

/// A paired device sees the teams. Only the home computer changes them.
pub fn remote() -> Router<Arc<AssembledHost>> {
    Router::new()
        .route("/rpc/v1/teams", get(teams))
        .route("/rpc/v1/teams/{id}/note", get(team_note))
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
    if let Some(old_name) = before.filter(|old| old != &team.name) {
        host.bot_access.team_renamed(&old_name, &team.name);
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
