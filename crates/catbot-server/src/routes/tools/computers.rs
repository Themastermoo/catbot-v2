//! Bots' computers and their live view, and secrets from 1Password.

use std::sync::Arc;

use axum::body::Body;
use axum::extract::{Path, Request, State};
use axum::http::{HeaderName, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use bot_computers::{Change, Computers, Watching};
use hyper_util::rt::TokioIo;
use secret_broker::{Broker, Connection};
use serde::Deserialize;
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use super::{Answer, Host, Refusal, on};

pub fn home() -> Router<Host> {
    both()
        .route("/rpc/v1/computers/{bot_id}", put(change))
        .route("/rpc/v1/computers/{bot_id}/reset", post(reset))
        .route("/rpc/v1/computers/{bot_id}/view", get(view))
        .route("/computer/view/{*file}", get(view_file))
        .route("/computer/{bot_id}/websockify", get(screen))
        .route("/rpc/v1/secrets", get(secrets))
        .route("/rpc/v1/secrets/connection", put(connect))
        .route("/rpc/v1/secrets/bots", put(secret_bots))
}

pub fn remote() -> Router<Host> {
    both().route("/rpc/v1/secrets", get(secrets))
}

fn both() -> Router<Host> {
    Router::new()
        .route("/rpc/v1/computers", get(list))
        .route("/rpc/v1/computers/{bot_id}/start", post(start))
        .route("/rpc/v1/computers/{bot_id}/stop", post(stop))
        .route("/rpc/v1/computers/{bot_id}/hold", post(hold))
}

fn computers(host: &Host) -> Result<&Arc<Computers>, Refusal> {
    on(&host.tools.computers, "Bots' computers")
}

async fn list(State(host): State<Host>) -> Answer {
    Ok(Json(computers(&host)?.view().await))
}

async fn change(State(host): State<Host>, Path(bot): Path<String>, Json(body): Json<Change>) -> Answer {
    computers(&host)?.change(&bot, body).await?;
    list(State(host)).await
}

/// The first start takes minutes, so it goes on by itself; `computers.changed` follows it.
async fn start(State(host): State<Host>, Path(bot): Path<String>) -> Answer {
    let c = Arc::clone(computers(&host)?);
    let work = tokio::spawn(async move { c.start(&bot).await });
    // Long enough to say at once that it can't.
    if let Ok(done) = tokio::time::timeout(std::time::Duration::from_millis(300), work).await {
        done.unwrap_or_else(|_| Err("the start broke off".into()))?;
    }
    list(State(host)).await
}

async fn stop(State(host): State<Host>, Path(bot): Path<String>) -> Answer {
    computers(&host)?.stop(&bot).await?;
    list(State(host)).await
}

async fn reset(State(host): State<Host>, Path(bot): Path<String>) -> Answer {
    computers(&host)?.reset(&bot).await?;
    list(State(host)).await
}

#[derive(Deserialize)]
struct Hold {
    held: bool,
}

/// The person takes the computer, or hands it back.
async fn hold(State(host): State<Host>, Path(bot): Path<String>, Json(body): Json<Hold>) -> Answer {
    computers(&host)?.hold(&bot, body.held)?;
    list(State(host)).await
}

// ---- The live view ----

/// Where to watch a bot's screen, and where to use it.
async fn view(State(host): State<Host>, Path(bot): Path<String>) -> Answer {
    // Throws away the mark at once: this only checks that the computer is on.
    let _ = computers(&host)?.screen_port(&bot).await?;
    let name: String = bot.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-_.".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect();
    let page = |only: u8| format!("/computer/view/vnc.html?autoconnect=1&reconnect=1&resize=scale&show_dot=1&view_only={only}&path=computer/{name}/websockify");
    Ok(Json(json!({ "watch": page(1), "use": page(0) })))
}

/// The view's own files, copied from the image when it was built.
async fn view_file(State(host): State<Host>, Path(file): Path<String>) -> Result<Response, Refusal> {
    let missing = || Refusal(StatusCode::NOT_FOUND, "not here".into());
    let path = computers(&host)?.view_file(&file).ok_or_else(missing)?;
    let bytes = tokio::fs::read(&path).await.map_err(|_| missing())?;
    let kind = match path.extension().and_then(|e| e.to_str()) {
        Some("html") => "text/html; charset=utf-8",
        Some("js" | "mjs") => "application/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("json") => "application/json",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        _ => "application/octet-stream",
    };
    Ok(([(header::CONTENT_TYPE, kind), (header::CACHE_CONTROL, "no-cache"), (header::X_CONTENT_TYPE_OPTIONS, "nosniff")], bytes).into_response())
}

/// The screen's websocket, carried to the bot's box. The home door's guard already refused other
/// websites.
async fn screen(State(host): State<Host>, Path(bot): Path<String>, mut req: Request) -> Result<Response, Refusal> {
    let silent = |_| Refusal(StatusCode::BAD_GATEWAY, "its screen didn't answer".into());
    let ours = req.extensions_mut().remove::<hyper::upgrade::OnUpgrade>().ok_or_else(|| Refusal::from("this address is a websocket".to_string()))?;
    let (port, watching) = computers(&host)?.screen_port(&bot).await?;
    let mut box_side = TcpStream::connect(("127.0.0.1", port)).await.map_err(silent)?;
    let mut ask = format!("GET /websockify HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n");
    for name in [header::SEC_WEBSOCKET_KEY, header::SEC_WEBSOCKET_VERSION, header::SEC_WEBSOCKET_PROTOCOL] {
        if let Some(value) = req.headers().get(&name).and_then(|v| v.to_str().ok()) {
            ask.push_str(&format!("{name}: {value}\r\n"));
        }
    }
    box_side.write_all(format!("{ask}\r\n").as_bytes()).await.map_err(silent)?;
    let head = tokio::time::timeout(std::time::Duration::from_secs(10), read_head(&mut box_side)).await.ok().flatten();
    let head = head.filter(|h| h.starts_with("HTTP/1.1 101")).ok_or_else(|| Refusal(StatusCode::BAD_GATEWAY, "its screen turned the view away".into()))?;
    let mut answer = Response::builder().status(StatusCode::SWITCHING_PROTOCOLS).header(header::CONNECTION, "Upgrade").header(header::UPGRADE, "websocket");
    for line in head.lines().skip(1) {
        let Some((name, value)) = line.split_once(':') else { continue };
        let name = name.trim().to_ascii_lowercase();
        if matches!(name.as_str(), "sec-websocket-accept" | "sec-websocket-protocol")
            && let Ok(name) = HeaderName::try_from(name)
        {
            answer = answer.header(name, value.trim());
        }
    }
    tokio::spawn(carry(ours, box_side, watching));
    answer.body(Body::empty()).map_err(|_| Refusal(StatusCode::BAD_GATEWAY, "its screen's answer didn't read".into()))
}

/// The head of an HTTP answer, a byte at a time so that none of what follows is taken.
async fn read_head(stream: &mut TcpStream) -> Option<String> {
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        if head.len() > 8192 {
            return None;
        }
        head.push(stream.read_u8().await.ok()?);
    }
    String::from_utf8(head).ok()
}

async fn carry(ours: hyper::upgrade::OnUpgrade, mut box_side: TcpStream, watching: Watching) {
    if let Ok(ours) = ours.await {
        let _ = tokio::io::copy_bidirectional(&mut TokioIo::new(ours), &mut box_side).await;
    }
    drop(watching);
}

// ---- Secrets ----

fn broker(host: &Host) -> Result<&Arc<Broker>, Refusal> {
    on(&host.tools.secrets, "Secrets")
}

/// Names, references and the token's last four characters; never a value.
async fn secrets(State(host): State<Host>) -> Answer {
    Ok(Json(broker(&host)?.view()?))
}

async fn connect(State(host): State<Host>, Json(body): Json<Connection>) -> Answer {
    broker(&host)?.connect(body).await?;
    host.tools.changed("secrets.changed", "secret-broker", json!({}));
    secrets(State(host)).await
}

#[derive(Deserialize)]
struct Bots {
    bot_ids: Vec<String>,
}

async fn secret_bots(State(host): State<Host>, Json(body): Json<Bots>) -> Answer {
    broker(&host)?.set_bots(&body.bot_ids)?;
    host.tools.changed("secrets.changed", "secret-broker", json!({}));
    secrets(State(host)).await
}
