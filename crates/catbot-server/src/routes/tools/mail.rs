//! Mailboxes and written emails.

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::routing::{get, patch, post};
use axum::{Json, Router};
use email_box::{AccountChange, EmailBox, NewDraft};
use serde::Deserialize;
use serde_json::json;
use uuid::Uuid;

use super::{Answer, Host, on};

pub fn home() -> Router<Host> {
    Router::new()
        .route("/rpc/v1/email/accounts", get(accounts).post(add))
        .route("/rpc/v1/email/accounts/{id}", patch(change).delete(remove))
        .route("/rpc/v1/email/accounts/{id}/test", post(test))
        .merge(drafts_routes())
}

pub fn remote() -> Router<Host> {
    drafts_routes()
}

/// A paired device may read the drafts and say yes or no to one, as to any question.
fn drafts_routes() -> Router<Host> {
    Router::new()
        .route("/rpc/v1/email/drafts", get(drafts).post(write))
        .route("/rpc/v1/email/drafts/{id}/send", post(send))
        .route("/rpc/v1/email/drafts/{id}/reject", post(reject))
}

fn mail(host: &Host) -> Result<&Arc<EmailBox>, super::Refusal> {
    on(&host.tools.mail, "Email")
}

fn told(host: &Host) {
    host.tools.changed("email.changed", "email-box", json!({}));
}

async fn accounts(State(host): State<Host>) -> Answer {
    Ok(Json(json!({ "accounts": mail(&host)?.accounts()? })))
}

#[derive(Deserialize)]
struct Add {
    account_id: Option<String>,
    #[serde(flatten)]
    change: AccountChange,
}

/// Adds a mailbox once it lets Catbot in. `known` servers are filled in from the address.
async fn add(State(host): State<Host>, Json(body): Json<Add>) -> Answer {
    let id = body.account_id.map(|i| i.trim().to_string()).filter(|i| !i.is_empty()).unwrap_or_else(|| Uuid::new_v4().simple().to_string()[..12].to_string());
    let account = mail(&host)?.save_account(&id, body.change).await?;
    told(&host);
    Ok(Json(json!({ "account": account })))
}

async fn change(State(host): State<Host>, Path(id): Path<String>, Json(body): Json<AccountChange>) -> Answer {
    let mail = mail(&host)?;
    if !mail.accounts()?.iter().any(|a| a.account_id == id) {
        return Err("there's no such mailbox".to_string().into());
    }
    let account = mail.save_account(&id, body).await?;
    told(&host);
    Ok(Json(json!({ "account": account })))
}

async fn remove(State(host): State<Host>, Path(id): Path<String>) -> Answer {
    mail(&host)?.remove_account(&id)?;
    told(&host);
    Ok(Json(json!({ "removed": id })))
}

async fn test(State(host): State<Host>, Path(id): Path<String>) -> Answer {
    mail(&host)?.test_account(&id).await?;
    Ok(Json(json!({ "ok": true })))
}

async fn drafts(State(host): State<Host>) -> Answer {
    Ok(Json(json!({ "drafts": mail(&host)?.drafts()? })))
}

async fn write(State(host): State<Host>, Json(body): Json<NewDraft>) -> Answer {
    let draft = mail(&host)?.add_draft(body)?;
    told(&host);
    Ok(Json(json!({ "draft": draft })))
}

/// The person's press on Send is the yes.
async fn send(State(host): State<Host>, Path(id): Path<Uuid>) -> Answer {
    let sent = mail(&host)?.send_draft(id).await;
    told(&host);
    Ok(Json(json!({ "draft": sent? })))
}

async fn reject(State(host): State<Host>, Path(id): Path<Uuid>) -> Answer {
    let draft = mail(&host)?.reject_draft(id)?;
    told(&host);
    Ok(Json(json!({ "draft": draft })))
}
