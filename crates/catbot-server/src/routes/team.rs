//! Hand-offs, channels, schedules, triggers, tasks and the Inbox. Adapters only: each handler reads the request, calls a brick, and answers.

use std::sync::Arc;

use automation_hub::{HookCall, HookRefusal, Triggers};
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, patch, post, put};
use axum::{Json, Router};
use chrono::Utc;
use serde::Deserialize;
use serde_json::{Value, json};
use team_port::{AgentEnvelope, HandoffRules, HandoffRulesPort, HandoffStorePort, TeamBusPort};
use uuid::Uuid;

use crate::assembly::AssembledHost;

pub(super) type Host = State<Arc<AssembledHost>>;
pub(super) type Answer = Result<Json<Value>, Refused>;

/// Why not, in words for the person.
pub(super) struct Refused(pub StatusCode, pub String);

impl IntoResponse for Refused {
    fn into_response(self) -> Response {
        (self.0, Json(json!({ "error": self.1 }))).into_response()
    }
}

impl From<String> for Refused {
    fn from(why: String) -> Self {
        // The bricks begin with these words when the thing itself is missing.
        let missing = why.starts_with("There is no such");
        Self(if missing { StatusCode::NOT_FOUND } else { StatusCode::BAD_REQUEST }, why)
    }
}

/// The brick, or that this part is off.
fn on<'a, T>(brick: &'a Option<T>, name: &str) -> Result<&'a T, Refused> {
    brick.as_ref().ok_or_else(|| Refused(StatusCode::SERVICE_UNAVAILABLE, format!("{name} could not start. Restart Catbot; if it stays off, look in its log.")))
}

fn found(yes: bool, what: &str) -> Result<Json<Value>, Refused> {
    if yes { Ok(Json(json!({ "ok": true }))) } else { Err(Refused(StatusCode::NOT_FOUND, format!("There is no such {what}."))) }
}

/// Served at the home door.
pub fn home() -> Router<Arc<AssembledHost>> {
    shared()
        .merge(public())
        // A webhook's address holds a key: only the home computer makes and changes triggers.
        .route("/rpc/v1/triggers", get(triggers).post(add_trigger))
        .route("/rpc/v1/triggers/app-event", post(emit_app_event))
        .route("/rpc/v1/triggers/{id}", patch(change_trigger).delete(delete_trigger))
        .route("/rpc/v1/triggers/{id}/address", post(new_address))
}

/// Served to paired devices too, behind their key. Leave out what only the home computer may do.
pub fn remote() -> Router<Arc<AssembledHost>> {
    shared().route("/rpc/v1/triggers", get(triggers))
}

/// Served at both doors without a device's key: a webhook's own key is in its address.
pub fn public() -> Router<Arc<AssembledHost>> {
    Router::new().route("/hooks/{key}", post(hook).layer(DefaultBodyLimit::max(Triggers::BODY_MAX)))
}

fn shared() -> Router<Arc<AssembledHost>> {
    Router::new()
        .route("/rpc/v1/handoffs", get(handoffs))
        .route("/rpc/v1/handoffs/rules", get(handoff_rules).put(set_handoff_rules))
        .route("/rpc/v1/handoffs/{id}/stop", post(stop_handoff))
        .route("/rpc/v1/handoffs/{id}/steer", post(steer_handoff))
        .route("/rpc/v1/handoffs/{id}/retry", post(retry_handoff))
        .route("/rpc/v1/tasks", get(tasks).post(add_task))
        .route("/rpc/v1/tasks/{id}", patch(change_task).delete(delete_task))
        .route("/rpc/v1/channels", get(channels).post(add_channel))
        .route("/rpc/v1/channels/{id}", get(channel).patch(change_channel).delete(delete_channel))
        .route("/rpc/v1/channels/{id}/messages", get(channel_messages).post(say_in_channel))
        .route("/rpc/v1/channels/{id}/members", post(add_channel_member))
        .route("/rpc/v1/channels/{id}/stop", post(stop_channel))
        .route("/rpc/v1/schedules", get(schedules).post(add_schedule))
        .route("/rpc/v1/schedules/{id}", patch(change_schedule).delete(delete_schedule))
        .route("/rpc/v1/schedules/{id}/run", post(run_schedule))
        .route("/rpc/v1/schedules/{id}/runs", get(schedule_runs))
        .route("/rpc/v1/schedules/{id}/stop", post(stop_schedule))
        .route("/rpc/v1/scheduled-messages", get(scheduled_messages).post(schedule_message))
        .route("/rpc/v1/scheduled-messages/{id}", axum::routing::delete(delete_scheduled_message))
        .route("/rpc/v1/triggers/{id}/run", post(run_trigger))
        .route("/rpc/v1/triggers/{id}/runs", get(trigger_runs))
        .route("/rpc/v1/inbox", get(inbox))
        .route("/rpc/v1/inbox/read-all", post(read_all))
        .route("/rpc/v1/inbox/{id}/read", post(read_item))
        .route("/rpc/v1/inbox/{id}", axum::routing::delete(dismiss_item))
        .route("/rpc/v1/bursts", get(bursts))
        .route("/rpc/v1/bursts/{id}/{what}", post(burst_action))
        .route("/rpc/v1/reviews", get(reviews))
        .route("/rpc/v1/reviews/bots/{id}", put(set_review))
        .route("/rpc/v1/reviews/{id}/answer", post(answer_review))
        .route("/rpc/v1/chief/settings", get(chief_settings).put(set_chief_settings))
        .route("/rpc/v1/chief/brief", post(chief_brief))
        .route("/rpc/v1/chief/changes", get(chief_changes))
        .route("/rpc/v1/chief/changes/{id}/undo", post(undo_change))
        .route("/rpc/v1/team/archived", get(archived_bots))
        .route("/rpc/v1/team/archived/{bot_id}", put(archive_bot))
        // Work that the page gives a bot itself.
        .route("/rpc/v1/team/dispatch", post(dispatch))
}

// Hand-offs

async fn handoffs(State(host): Host) -> Answer {
    let runner = &host.team.runner;
    Ok(Json(json!({ "handoffs": runner.list(100).iter().map(|h| runner.shown(h)).collect::<Vec<_>>() })))
}

async fn stop_handoff(State(host): Host, Path(id): Path<Uuid>) -> Answer {
    let runner = &host.team.runner;
    let h = runner.get(id).ok_or_else(|| "There is no such hand-off.".to_string())?;
    if !runner.stop(id) {
        return Err(Refused(StatusCode::CONFLICT, "It has ended already.".into()));
    }
    Ok(Json(json!({ "ok": true, "handoff": runner.get(id).as_ref().map(|h| runner.shown(h)).unwrap_or(runner.shown(&h)) })))
}

async fn steer_handoff(State(host): Host, Path(id): Path<Uuid>, Json(body): Json<Value>) -> Answer {
    let text = body["text"].as_str().map(str::trim).filter(|t| !t.is_empty()).ok_or_else(|| "Write something first.".to_string())?;
    match host.team.runner.steer(id, text).await {
        Some(steered) => Ok(Json(json!({ "steered": steered }))),
        None => Err(Refused(StatusCode::CONFLICT, "It has ended already.".into())),
    }
}

async fn retry_handoff(State(host): Host, Path(id): Path<Uuid>) -> Answer {
    let h = host.team.runner.retry(id)?;
    Ok(Json(json!({ "handoff": host.team.runner.shown(&h) })))
}

async fn handoff_rules(State(host): Host) -> Answer {
    Ok(Json(json!({ "rules": host.agent_team.rules() })))
}

/// Any of the rules. The rest stay.
async fn set_handoff_rules(State(host): Host, Json(body): Json<Value>) -> Answer {
    let mut now = json!(host.agent_team.rules());
    for (key, value) in body.as_object().into_iter().flatten() {
        now[key] = value.clone();
    }
    let rules: HandoffRules = serde_json::from_value(now).map_err(|e| format!("Catbot cannot read those limits: {e}."))?;
    let rules = host.agent_team.set_rules(rules).map_err(|e| e.to_string())?;
    host.team.runner.pump();
    Ok(Json(json!({ "rules": rules })))
}

async fn dispatch(State(host): Host, Json(envelope): Json<AgentEnvelope>) -> Answer {
    host.agent_team.dispatch(envelope).map_err(|e| e.to_string())?;
    Ok(Json(json!({ "ok": true })))
}

// Task board

async fn tasks(State(host): Host) -> Answer {
    Ok(Json(json!({ "tasks": on(&host.team.board, "The task board")?.list() })))
}

async fn add_task(State(host): Host, Json(body): Json<Value>) -> Answer {
    // The task may come bare or as `{task: {...}}`.
    let body = if body["task"].is_object() { &body["task"] } else { &body };
    Ok(Json(json!({ "task": on(&host.team.board, "The task board")?.add(body, "person", 0)? })))
}

async fn change_task(State(host): Host, Path(id): Path<Uuid>, Json(body): Json<Value>) -> Answer {
    let body = if body["task"].is_object() { &body["task"] } else { &body };
    Ok(Json(json!({ "task": on(&host.team.board, "The task board")?.update(id, body)? })))
}

async fn delete_task(State(host): Host, Path(id): Path<Uuid>) -> Answer {
    on(&host.team.board, "The task board")?.delete(id)?;
    Ok(Json(json!({ "ok": true })))
}

// Channels

async fn channels(State(host): Host) -> Answer {
    let channels = on(&host.team.channels, "Channels")?;
    Ok(Json(json!({ "channels": channels.list().iter().map(|c| channels.shown(c)).collect::<Vec<_>>() })))
}

async fn add_channel(State(host): Host, Json(body): Json<Value>) -> Answer {
    let channels = on(&host.team.channels, "Channels")?;
    Ok(Json(json!({ "channel": channels.shown(&channels.create(&body)?) })))
}

#[derive(Deserialize)]
struct Limit {
    #[serde(default = "fifty")]
    limit: usize,
}

fn fifty() -> usize {
    50
}

async fn channel(State(host): Host, Path(id): Path<String>, Query(q): Query<Limit>) -> Answer {
    let channels = on(&host.team.channels, "Channels")?;
    let c = channels.get(&id).ok_or_else(|| "There is no such channel.".to_string())?;
    let members: Vec<Value> = c.members.iter().map(|m| json!({ "bot_id": m, "role": if c.lead.as_ref() == Some(m) { "lead" } else { "member" } })).collect();
    Ok(Json(json!({ "channel": channels.shown(&c), "messages": channels.messages(&id, q.limit.min(500)), "members": members })))
}

async fn channel_messages(host: Host, id: Path<String>, limit: Query<Limit>) -> Answer {
    channel(host, id, limit).await
}

async fn say_in_channel(State(host): Host, Path(id): Path<String>, Json(body): Json<Value>) -> Answer {
    if body["sender_is_bot"] == true {
        return Err("The bots in a channel answer by themselves.".to_string().into());
    }
    let text = body["text"].as_str().or(body["body"].as_str()).unwrap_or_default();
    let (message, waits) = on(&host.team.channels, "Channels")?.say(&id, text)?;
    Ok(Json(json!({ "message": message, "queued": waits })))
}

async fn change_channel(State(host): Host, Path(id): Path<String>, Json(body): Json<Value>) -> Answer {
    let channels = on(&host.team.channels, "Channels")?;
    Ok(Json(json!({ "channel": channels.shown(&channels.update(&id, &body)?) })))
}

async fn add_channel_member(State(host): Host, Path(id): Path<String>, Json(body): Json<Value>) -> Answer {
    let channels = on(&host.team.channels, "Channels")?;
    let bot = body["bot_id"].as_str().unwrap_or_default();
    let c = channels.add_member(&id, bot, body["role"] == "lead")?;
    Ok(Json(json!({ "member": { "channel_id": id, "bot_id": bot, "role": if c.lead.as_deref() == Some(bot) { "lead" } else { "member" } }, "channel": channels.shown(&c) })))
}

async fn delete_channel(State(host): Host, Path(id): Path<String>) -> Answer {
    on(&host.team.channels, "Channels")?.delete(&id)?;
    Ok(Json(json!({ "ok": true })))
}

async fn stop_channel(State(host): Host, Path(id): Path<String>) -> Answer {
    Ok(Json(json!({ "stopped": on(&host.team.channels, "Channels")?.stop(&id) })))
}

// Schedules and messages for later

async fn schedules(State(host): Host) -> Answer {
    let s = on(&host.team.schedules, "Schedules")?;
    Ok(Json(json!({ "schedules": s.list().iter().map(|x| s.shown(x)).collect::<Vec<_>>(), "time_zone": schedules::home_zone() })))
}

async fn add_schedule(State(host): Host, Json(body): Json<Value>) -> Answer {
    let s = on(&host.team.schedules, "Schedules")?;
    Ok(Json(json!({ "schedule": s.shown(&s.create(&body, "person", Utc::now())?) })))
}

async fn change_schedule(State(host): Host, Path(id): Path<Uuid>, Json(body): Json<Value>) -> Answer {
    let s = on(&host.team.schedules, "Schedules")?;
    Ok(Json(json!({ "schedule": s.shown(&s.update(id, &body, Utc::now())?) })))
}

async fn delete_schedule(State(host): Host, Path(id): Path<Uuid>) -> Answer {
    found(on(&host.team.schedules, "Schedules")?.delete(id), "schedule")
}

async fn run_schedule(State(host): Host, Path(id): Path<Uuid>) -> Answer {
    Ok(Json(json!({ "run": on(&host.team.schedules, "Schedules")?.run_now(id)? })))
}

async fn schedule_runs(State(host): Host, Path(id): Path<Uuid>) -> Answer {
    Ok(Json(json!({ "runs": on(&host.team.schedules, "Schedules")?.runs(id) })))
}

async fn stop_schedule(State(host): Host, Path(id): Path<Uuid>) -> Answer {
    Ok(Json(json!({ "stopped": on(&host.team.schedules, "Schedules")?.stop(id) })))
}

async fn scheduled_messages(State(host): Host) -> Answer {
    Ok(Json(json!({ "messages": on(&host.team.schedules, "Schedules")?.messages() })))
}

async fn schedule_message(State(host): Host, Json(body): Json<Value>) -> Answer {
    Ok(Json(json!({ "message": on(&host.team.schedules, "Schedules")?.schedule_message(&body, Utc::now())? })))
}

async fn delete_scheduled_message(State(host): Host, Path(id): Path<Uuid>) -> Answer {
    found(on(&host.team.schedules, "Schedules")?.delete_message(id), "waiting message")
}

// Triggers

async fn triggers(State(host): Host) -> Answer {
    let t = on(&host.team.triggers, "Triggers")?;
    Ok(Json(json!({ "triggers": t.list().iter().map(|x| t.shown(x)).collect::<Vec<_>>() })))
}

/// For a webhook, `address` is its path with the key. It is shown this once.
async fn add_trigger(State(host): Host, Json(body): Json<Value>) -> Answer {
    let t = on(&host.team.triggers, "Triggers")?;
    let (made, key) = t.create(&body, "person")?;
    Ok(Json(json!({ "trigger": t.shown(&made), "address": key.map(|k| format!("/hooks/{k}")) })))
}

async fn change_trigger(State(host): Host, Path(id): Path<Uuid>, Json(body): Json<Value>) -> Answer {
    let t = on(&host.team.triggers, "Triggers")?;
    Ok(Json(json!({ "trigger": t.shown(&t.update(id, &body)?) })))
}

async fn delete_trigger(State(host): Host, Path(id): Path<Uuid>) -> Answer {
    found(on(&host.team.triggers, "Triggers")?.delete(id), "trigger")
}

/// A new address. The old one stops.
async fn new_address(State(host): Host, Path(id): Path<Uuid>) -> Answer {
    Ok(Json(json!({ "address": format!("/hooks/{}", on(&host.team.triggers, "Triggers")?.new_key(id)?) })))
}

#[derive(Deserialize)]
struct AppEventBody {
    app: String,
    event: String,
    #[serde(default)]
    payload: serde_json::Value,
    #[serde(default)]
    allowed_bots: Vec<String>,
}

async fn emit_app_event(State(host): Host, Json(body): Json<AppEventBody>) -> Answer {
    use crew_port::{AppEvent, ArrivalsPort};
    let t = on(&host.team.triggers, "Triggers")?;
    let allowed = if body.allowed_bots.is_empty() {
        host.chat_hub.list_bots().unwrap_or_default().into_iter().map(|b| b.bot_id).collect()
    } else {
        body.allowed_bots
    };
    let started = t.app_event(&AppEvent {
        app: body.app.trim().to_string(),
        event: body.event.trim().to_string(),
        data: body.payload,
        allowed_bots: allowed,
    });
    Ok(Json(json!({ "ok": true, "started": started })))
}

async fn run_trigger(State(host): Host, Path(id): Path<Uuid>) -> Answer {
    Ok(Json(json!({ "run": on(&host.team.triggers, "Triggers")?.run_now(id)? })))
}

async fn trigger_runs(State(host): Host, Path(id): Path<Uuid>) -> Answer {
    Ok(Json(json!({ "runs": on(&host.team.triggers, "Triggers")?.runs(id) })))
}

async fn hook(State(host): Host, Path(key): Path<String>, headers: HeaderMap, body: Bytes) -> Answer {
    let head = |name: &str| headers.get(name).and_then(|v| v.to_str().ok());
    let event = ["x-github-event", "x-gitlab-event", "x-event-type", "x-event"].iter().find_map(|h| head(h));
    let call = HookCall { key: &key, content_type: head("content-type").unwrap_or_default(), event, body: &body };
    match on(&host.team.triggers, "Triggers")?.hook(call) {
        // The sender learns nothing of the bot or its chat.
        Ok(run) => Ok(Json(json!({ "ok": true, "state": run.state }))),
        Err(HookRefusal::NotHere) => Err(Refused(StatusCode::NOT_FOUND, "There is no such address.".into())),
        Err(HookRefusal::Paused) => Err(Refused(StatusCode::CONFLICT, "This trigger is paused.".into())),
        Err(HookRefusal::TooMany) => Err(Refused(StatusCode::TOO_MANY_REQUESTS, "Too many calls. Wait a minute.".into())),
        Err(HookRefusal::TooBig) => Err(Refused(StatusCode::PAYLOAD_TOO_LARGE, "At most 256 KB.".into())),
        Err(HookRefusal::CannotStart(_)) => Err(Refused(StatusCode::SERVICE_UNAVAILABLE, "It cannot start now.".into())),
    }
}

// Inbox

async fn inbox(State(host): Host) -> Answer {
    let inbox = on(&host.team.inbox, "The Inbox")?;
    Ok(Json(json!({ "items": inbox.list(200), "count": inbox.count() })))
}

async fn read_item(State(host): Host, Path(id): Path<i64>) -> Answer {
    found(on(&host.team.inbox, "The Inbox")?.mark_read(id), "item")
}

async fn read_all(State(host): Host) -> Answer {
    on(&host.team.inbox, "The Inbox")?.mark_all_read();
    Ok(Json(json!({ "ok": true })))
}

async fn dismiss_item(State(host): Host, Path(id): Path<i64>) -> Answer {
    if on(&host.team.inbox, "The Inbox")?.dismiss(id) {
        return Ok(Json(json!({ "ok": true })));
    }
    Err(Refused(StatusCode::CONFLICT, "This one waits for your answer.".into()))
}

// Bursts and reviews

async fn bursts(State(host): Host) -> Answer {
    Ok(Json(json!({ "bursts": on(&host.team.bursts, "Bursts")?.list(50) })))
}

async fn burst_action(State(host): Host, Path((id, what)): Path<(Uuid, String)>, body: Bytes) -> Answer {
    let bursts = on(&host.team.bursts, "Bursts")?;
    let body: Value = serde_json::from_slice(&body).unwrap_or_default();
    let burst = match what.as_str() {
        "run" => bursts.run(id, body.get("items"))?,
        "cancel" => bursts.cancel(id)?,
        "retry" => bursts.retry(id)?,
        _ => return Err(Refused(StatusCode::NOT_FOUND, "A burst can run, cancel or retry.".into())),
    };
    Ok(Json(json!({ "burst": burst })))
}

async fn reviews(State(host): Host) -> Answer {
    let reviews = on(&host.team.reviews, "The review check")?;
    Ok(Json(json!({ "bots": reviews.bots(), "reviews": reviews.open() })))
}

async fn set_review(State(host): Host, Path(id): Path<String>, Json(body): Json<Value>) -> Answer {
    let yes = body["on"].as_bool().ok_or_else(|| "Say on or off.".to_string())?;
    on(&host.team.reviews, "The review check")?.set(&id, yes);
    Ok(Json(json!({ "bot_id": id, "on": yes })))
}

async fn answer_review(State(host): Host, Path(id): Path<Uuid>, Json(body): Json<Value>) -> Answer {
    let good = body["good"].as_bool().ok_or_else(|| "Say whether it is good.".to_string())?;
    on(&host.team.reviews, "The review check")?.answer(id, good, body["note"].as_str().unwrap_or_default())?;
    Ok(Json(json!({ "ok": true })))
}

// Chief of Staff

async fn chief_settings(State(host): Host) -> Answer {
    Ok(Json(json!({ "settings": on(&host.team.chief, "The Chief of Staff")?.settings() })))
}

async fn set_chief_settings(State(host): Host, Json(body): Json<Value>) -> Answer {
    let body = if body["settings"].is_object() { &body["settings"] } else { &body };
    Ok(Json(json!({ "settings": on(&host.team.chief, "The Chief of Staff")?.set_settings(body)? })))
}

async fn chief_brief(State(host): Host) -> Answer {
    Ok(Json(json!({ "run": on(&host.team.chief, "The Chief of Staff")?.brief(Utc::now())? })))
}

async fn chief_changes(State(host): Host) -> Answer {
    Ok(Json(json!({ "changes": on(&host.team.chief, "The Chief of Staff")?.changes() })))
}

async fn undo_change(State(host): Host, Path(id): Path<Uuid>) -> Answer {
    Ok(Json(json!({ "change": on(&host.team.chief, "The Chief of Staff")?.undo(id)? })))
}

async fn archived_bots(State(host): Host) -> Answer {
    Ok(Json(json!({ "bot_ids": host.team.crew.archived() })))
}

async fn archive_bot(State(host): Host, Path(bot_id): Path<String>, Json(body): Json<Value>) -> Answer {
    let archived = body["archived"].as_bool().ok_or_else(|| "Say archived or not.".to_string())?;
    host.chat_hub.get_bot(&bot_id).map_err(|_| "There is no such bot.".to_string())?;
    host.team.crew.set_archived(&bot_id, archived)?;
    Ok(Json(json!({ "bot_id": bot_id, "archived": archived })))
}
