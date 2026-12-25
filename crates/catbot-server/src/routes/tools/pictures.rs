//! Pictures, and ComfyUI.

use std::sync::Arc;

use asset_bus::AssetBusPort;
use axum::extract::State;
use axum::routing::{get, post};
use axum::{Json, Router};
use chat_hub::{ChatAttachment, NewMessage};
use comfy_client::Comfy;
use picture_maker::{Picture, Pictures};
use serde::Deserialize;
use serde_json::json;
use uuid::Uuid;

use super::{Answer, Host, Refusal, on};

pub fn home() -> Router<Host> {
    Router::new()
        .route("/rpc/v1/pictures/settings", get(settings).put(change))
        .route("/rpc/v1/pictures", get(list).post(draw))
        .route("/rpc/v1/comfyui", get(comfyui).put(comfyui_change))
        .route("/rpc/v1/comfyui/start", post(comfyui_start))
        .route("/rpc/v1/comfyui/stop", post(comfyui_stop))
}

/// A paired device draws and looks, but changes no connection: a ComfyUI folder is a program that runs.
pub fn remote() -> Router<Host> {
    Router::new().route("/rpc/v1/pictures/settings", get(settings)).route("/rpc/v1/pictures", get(list).post(draw)).route("/rpc/v1/comfyui", get(comfyui))
}

fn pictures(host: &Host) -> Result<&Arc<Pictures>, Refusal> {
    on(&host.tools.pictures, "Pictures")
}

fn comfy(host: &Host) -> Result<&Arc<Comfy>, Refusal> {
    on(&host.tools.comfy, "ComfyUI")
}

async fn settings(State(host): State<Host>) -> Answer {
    Ok(Json(pictures(&host)?.view()))
}

async fn change(State(host): State<Host>, Json(body): Json<picture_maker::Change>) -> Answer {
    pictures(&host)?.change(body)?;
    settings(State(host)).await
}

async fn list(State(host): State<Host>) -> Answer {
    Ok(Json(json!({ "pictures": pictures(&host)?.list()? })))
}

/// The person's own picture (`/image`), so nobody is asked. `drawer` may be left out when one is
/// chosen in the settings.
#[derive(Deserialize)]
struct Draw {
    prompt: String,
    #[serde(default)]
    bot_id: String,
    thread_id: Option<Uuid>,
    drawer: Option<String>,
}

/// Answers at once; `picture.changed` says when it's done.
async fn draw(State(host): State<Host>, Json(body): Json<Draw>) -> Answer {
    if let Some(id) = body.thread_id
        && !host.chat_hub.get_thread(id).is_ok_and(|t| t.bot_id == body.bot_id)
    {
        return Err("There is no such chat.".to_string().into());
    }
    let (picture, work) = pictures(&host)?.start(&body.bot_id, body.thread_id, &body.prompt, body.drawer.as_deref())?;
    if let Some(chat) = body.thread_id {
        say(&host, chat, NewMessage { role: "user".into(), sender: "You".into(), content: format!("/image {}", picture.prompt), ..Default::default() });
        let host = Arc::clone(&host);
        // A picture that a bot makes comes with its answer. This one has no turn, so it is put in the chat here.
        tokio::spawn(async move {
            if let Ok(done) = work.await {
                say(&host, chat, drawn(&host, &done));
            }
        });
    }
    Ok(Json(json!({ "picture": picture })))
}

fn say(host: &Host, chat: Uuid, message: NewMessage) {
    if let (Ok(_), Ok(thread)) = (host.chat_hub.add_message(chat, &message), host.chat_hub.get_thread(chat)) {
        host.publish("thread.changed", "chat-hub", json!({ "thread_id": chat, "bot_id": thread.bot_id }));
    }
}

/// The line under which a finished picture stands, or why there is none.
fn drawn(host: &Host, p: &Picture) -> NewMessage {
    let file = p.asset_id.and_then(|id| host.connector_host.get(id).ok());
    let detail = Some(json!({ "picture_id": p.picture_id }));
    let by = |role: &str, content: String| NewMessage { role: role.into(), sender: format!("@{}", p.bot_id), content, detail: detail.clone(), ..Default::default() };
    match file {
        Some(f) => {
            let attachments = vec![ChatAttachment { asset_id: f.asset_id, name: f.filename, mime: f.mime_type, bytes: f.size_bytes }];
            NewMessage { attachments, ..by("assistant", format!("Drawn by {}.", p.label)) }
        }
        None => by("note", format!("{} couldn't draw it: {}.", p.label, p.problem.as_deref().unwrap_or("it gave no picture"))),
    }
}

async fn comfyui(State(host): State<Host>) -> Answer {
    Ok(Json(comfy(&host)?.view().await))
}

async fn comfyui_change(State(host): State<Host>, Json(body): Json<comfy_client::Change>) -> Answer {
    comfy(&host)?.change(body).await?;
    host.tools.changed("comfyui.changed", "comfy-client", json!({}));
    comfyui(State(host)).await
}

async fn comfyui_start(State(host): State<Host>) -> Answer {
    comfy(&host)?.start().await?;
    comfyui(State(host)).await
}

async fn comfyui_stop(State(host): State<Host>) -> Answer {
    comfy(&host)?.stop().await;
    comfyui(State(host)).await
}
