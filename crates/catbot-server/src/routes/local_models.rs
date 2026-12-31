//! Local Models Settings, Ollama warm-up ping, and systemd drop-in helper routes. Home door only.

use std::sync::Arc;
use std::time::Duration;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::assembly::AssembledHost;
use crate::local_prefs::LocalModelPrefs;

pub fn home() -> Router<Arc<AssembledHost>> {
    Router::new()
        .route("/rpc/v1/local-models/settings", get(get_settings).put(put_settings))
        .route("/rpc/v1/local-models/pitcrew/{bot_id}", post(set_bot_pitcrew))
        .route("/rpc/v1/local-models/chauffeur/{bot_id}", post(set_bot_pitcrew))
        .route("/rpc/v1/local-models/warmup", post(warmup_model))
        .route("/rpc/v1/local-models/apply-ollama-service", post(apply_ollama_service))
}

fn probe_ollama_service() -> Value {
    let env_raw = std::process::Command::new("systemctl")
        .args(["show", "ollama", "-p", "Environment", "--value"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).to_string())
        .unwrap_or_default();
    let active = std::process::Command::new("systemctl")
        .args(["is-active", "ollama"])
        .output()
        .ok()
        .is_some_and(|o| String::from_utf8_lossy(&o.stdout).trim() == "active");
    let override_exists = std::path::Path::new("/etc/systemd/system/ollama.service.d/override.conf").is_file();
    let flash_attention = env_raw.contains("OLLAMA_FLASH_ATTENTION=1")
        || env_raw.contains("OLLAMA_FLASH_ATTENTION=true");
    let keep_alive = env_raw
        .split_whitespace()
        .find_map(|tok| tok.strip_prefix("OLLAMA_KEEP_ALIVE="))
        .map(str::to_string);
    json!({
        "active": active,
        "override_exists": override_exists,
        "flash_attention": flash_attention,
        "keep_alive": keep_alive,
    })
}

async fn probe_ollama_ps() -> Vec<Value> {
    let url = std::env::var("OLLAMA_HOST")
        .ok()
        .filter(|u| !u.trim().is_empty())
        .map(|u| {
            if u.starts_with("http://") || u.starts_with("https://") {
                u
            } else {
                format!("http://{u}")
            }
        })
        .unwrap_or_else(|| "http://127.0.0.1:11434".into());
    let Ok(client) = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_millis(800))
        .build()
    else {
        return Vec::new();
    };
    let Ok(resp) = client.get(format!("{}/api/ps", url.trim_end_matches('/'))).send().await else {
        return Vec::new();
    };
    let Ok(val) = resp.json::<Value>().await else {
        return Vec::new();
    };
    val["models"].as_array().cloned().unwrap_or_default()
}

fn terminal_apply_command(prefs: &LocalModelPrefs) -> String {
    let unit = prefs.systemd_override_text();
    format!(
        "sudo mkdir -p /etc/systemd/system/ollama.service.d && sudo tee /etc/systemd/system/ollama.service.d/override.conf <<'EOF'\n{unit}EOF\nsudo systemctl daemon-reload && sudo systemctl restart ollama"
    )
}

async fn probe_pitcrew(endpoint: &str) -> Value {
    let Ok(client) = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_millis(600))
        .build()
    else {
        return json!({ "online": false });
    };
    let url = format!("{}/health", endpoint.trim_end_matches('/'));
    match client.get(&url).send().await {
        Ok(r) if r.status().is_success() => {
            let mut body = r.json::<Value>().await.unwrap_or_else(|_| json!({}));
            body["online"] = json!(true);
            body
        }
        _ => json!({ "online": false }),
    }
}

async fn get_settings(State(host): State<Arc<AssembledHost>>) -> Json<Value> {
    let prefs = LocalModelPrefs::load(&host.home_dir);
    // Together: each one that isn't there takes its whole time on Windows.
    let (service, loaded, pitcrew) = tokio::join!(
        async { tokio::task::spawn_blocking(probe_ollama_service).await.unwrap_or_else(|_| json!({})) },
        probe_ollama_ps(),
        probe_pitcrew(&prefs.pitcrew_endpoint),
    );
    Json(json!({
        "prefs": prefs,
        "service": service,
        "loaded_models": loaded,
        "pitcrew": pitcrew,
        "apply_command": terminal_apply_command(&prefs),
    }))
}

#[derive(Deserialize)]
struct PitCrewToggleReq {
    enabled: bool,
}

async fn set_bot_pitcrew(
    State(host): State<Arc<AssembledHost>>,
    Path(bot_id): Path<String>,
    Json(req): Json<PitCrewToggleReq>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let mut prefs = LocalModelPrefs::load(&host.home_dir);
    prefs.set_pitcrew(&bot_id, req.enabled);
    prefs
        .save(&host.home_dir)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e }))))?;
    host.publish(
        "local_models.changed",
        "local-models",
        json!({ "bot_id": bot_id, "pitcrew": req.enabled, "pitcrew_bots": prefs.pitcrew_bots }),
    );
    Ok(Json(json!({
        "ok": true,
        "bot_id": bot_id,
        "enabled": req.enabled,
        "pitcrew_bots": prefs.pitcrew_bots,
    })))
}

#[derive(Deserialize, Default)]
struct LocalPrefsPatch {
    keep_alive: Option<String>,
    prewarm_on_select: Option<bool>,
    default_think_off: Option<bool>,
    service_flash_attention: Option<bool>,
    service_keep_alive: Option<bool>,
}

async fn put_settings(
    State(host): State<Arc<AssembledHost>>,
    Json(patch): Json<LocalPrefsPatch>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let mut prefs = LocalModelPrefs::load(&host.home_dir);
    if let Some(ka) = patch.keep_alive {
        let clean = ka.trim().to_string();
        if !matches!(clean.as_str(), "5m" | "15m" | "30m" | "60m" | "-1") {
            return Err((StatusCode::BAD_REQUEST, Json(json!({ "error": "Unsupported keep_alive value." }))));
        }
        prefs.keep_alive = clean;
    }
    if let Some(v) = patch.prewarm_on_select {
        prefs.prewarm_on_select = v;
    }
    if let Some(v) = patch.default_think_off {
        prefs.default_think_off = v;
    }
    if let Some(v) = patch.service_flash_attention {
        prefs.service_flash_attention = v;
    }
    if let Some(v) = patch.service_keep_alive {
        prefs.service_keep_alive = v;
    }
    prefs
        .save(&host.home_dir)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e }))))?;
    host.engine_hub.set_local_patience(prefs.to_patience());
    Ok(Json(json!({
        "ok": true,
        "prefs": prefs,
        "apply_command": terminal_apply_command(&prefs),
    })))
}

#[derive(Deserialize, Default)]
struct WarmupReq {
    bot_id: Option<String>,
    model: Option<String>,
    #[serde(default)]
    force: bool,
}

async fn warmup_model(
    State(host): State<Arc<AssembledHost>>,
    Json(req): Json<WarmupReq>,
) -> Json<Value> {
    let prefs = LocalModelPrefs::load(&host.home_dir);
    if !req.force && !prefs.prewarm_on_select {
        return Json(json!({ "ok": true, "warmed": false, "reason": "prewarm_disabled" }));
    }
    let model = if let Some(m) = req.model.filter(|s| !s.trim().is_empty()) {
        m
    } else if let Some(bot_id) = req.bot_id {
        match host.chat_hub.get_bot(&bot_id) {
            Ok(bot) if bot.engine_id == "ollama" => bot.model.unwrap_or_default(),
            _ => return Json(json!({ "ok": true, "warmed": false, "reason": "not_ollama" })),
        }
    } else {
        return Json(json!({ "ok": true, "warmed": false, "reason": "no_model" }));
    };
    if model.trim().is_empty() {
        return Json(json!({ "ok": true, "warmed": false, "reason": "no_model" }));
    }

    let keep_alive_val = if prefs.keep_alive == "-1" {
        json!(-1)
    } else {
        json!(prefs.keep_alive)
    };
    let ollama_url = std::env::var("OLLAMA_HOST")
        .ok()
        .filter(|u| !u.trim().is_empty())
        .map(|u| if u.starts_with("http") { u } else { format!("http://{u}") })
        .unwrap_or_else(|| "http://127.0.0.1:11434".into());
    let endpoint = format!("{}/api/chat", ollama_url.trim_end_matches('/'));
    let client = host.http_client.clone();
    let model_name = model.clone();
    // Fire asynchronously so opening a bot chat never blocks the UI.
    tokio::spawn(async move {
        let _ = client
            .post(&endpoint)
            .json(&json!({
                "model": model_name,
                "messages": [],
                "keep_alive": keep_alive_val,
            }))
            .send()
            .await;
    });
    Json(json!({ "ok": true, "warmed": true, "model": model }))
}

async fn apply_ollama_service(
    State(host): State<Arc<AssembledHost>>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let prefs = LocalModelPrefs::load(&host.home_dir);
    let unit = prefs.systemd_override_text();
    let tmp = host.home_dir.join("ollama-override.tmp");
    std::fs::write(&tmp, &unit)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))))?;
    let tmp_str = tmp.to_string_lossy().to_string();
    let res = tokio::task::spawn_blocking(move || {
        let script = format!(
            "mkdir -p /etc/systemd/system/ollama.service.d && cp '{}' /etc/systemd/system/ollama.service.d/override.conf && chmod 644 /etc/systemd/system/ollama.service.d/override.conf && systemctl daemon-reload && systemctl restart ollama",
            tmp_str.replace('\'', "'\\''")
        );
        let out = std::process::Command::new("pkexec")
            .args(["sh", "-c", &script])
            .output();
        let _ = std::fs::remove_file(&tmp);
        out
    })
    .await
    .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))))?;

    match res {
        Ok(o) if o.status.success() => {
            let service = tokio::task::spawn_blocking(probe_ollama_service)
                .await
                .unwrap_or_else(|_| json!({}));
            Ok(Json(json!({ "ok": true, "service": service })))
        }
        Ok(o) => {
            let err = String::from_utf8_lossy(&o.stderr).trim().to_string();
            Err((
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": if err.is_empty() { "Cancelled or denied." } else { &err } })),
            ))
        }
        Err(e) => Err((
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": format!("Could not launch pkexec: {e}. Copy the terminal command instead.") })),
        )),
    }
}
