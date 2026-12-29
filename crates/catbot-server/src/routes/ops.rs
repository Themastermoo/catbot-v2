//! Updates with rollback and scrubbed crash report routes (`/rpc/v1/updates`, `/rpc/v1/crashes`).
//! Home door only.

use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use semver::Version;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::assembly::AssembledHost;

const GITHUB_REPO: &str = "Themastermoo/catbot-v2";

pub fn home() -> Router<Arc<AssembledHost>> {
    Router::new()
        .route("/rpc/v1/updates", get(get_updates))
        .route("/rpc/v1/updates/check", get(check_updates).post(check_updates))
        .route("/rpc/v1/updates/snapshot", post(create_snapshot))
        .route("/rpc/v1/updates/rollback", post(rollback_snapshot))
        .route("/rpc/v1/crashes", get(list_crashes).delete(clear_crashes))
        .route("/rpc/v1/crashes/{id}", delete(delete_crash))
}

pub fn remote() -> Router<Arc<AssembledHost>> {
    Router::new().route("/rpc/v1/updates/check", get(check_updates).post(check_updates))
}

fn read_crashes(home_dir: &std::path::Path) -> Vec<Value> {
    let dir = home_dir.join("crashes");
    if !dir.is_dir() {
        return Vec::new();
    }
    let mut out = Vec::new();
    if let Ok(rd) = std::fs::read_dir(&dir) {
        for entry in rd.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            if let Ok(raw) = std::fs::read_to_string(&path)
                && let Ok(val) = serde_json::from_str::<Value>(&raw)
            {
                out.push(val);
            }
        }
    }
    out.sort_by(|a, b| {
        b["occurred_at"]
            .as_str()
            .unwrap_or("")
            .cmp(a["occurred_at"].as_str().unwrap_or(""))
    });
    out.truncate(20);
    out
}

async fn get_updates(State(host): State<Arc<AssembledHost>>) -> Json<Value> {
    let snapshots = host.update_manager.list_snapshots();
    let settled = host.update_manager.settled();
    let crashes = read_crashes(&host.home_dir);
    Json(json!({
        "version": env!("CARGO_PKG_VERSION"),
        "os": std::env::consts::OS,
        "arch": std::env::consts::ARCH,
        "repo": GITHUB_REPO,
        "local_commit": local_git_head(),
        "settled": settled,
        "snapshots": snapshots,
        "crash_count": crashes.len(),
    }))
}

fn local_repo_dir() -> Option<PathBuf> {
    let home = std::env::var_os("HOME").map(PathBuf::from)?;
    let p = home.join("Projects").join("CatbotV2");
    p.join(".git").exists().then_some(p)
}

fn local_git_head() -> Option<String> {
    let dir = local_repo_dir()?;
    let out = Command::new("git")
        .args(["-C", &dir.to_string_lossy(), "rev-parse", "--short", "HEAD"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (!s.is_empty()).then_some(s)
}

fn parse_ver(raw: &str) -> Option<Version> {
    Version::parse(raw.trim().trim_start_matches(['v', 'V'])).ok()
}

fn is_newer_version(current: &str, candidate: &str) -> bool {
    match (parse_ver(current), parse_ver(candidate)) {
        (Some(cur), Some(cand)) => cand > cur,
        _ => candidate.trim().trim_start_matches('v') != current.trim().trim_start_matches('v'),
    }
}

async fn check_updates() -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let repo = std::env::var("CATBOT_V2_GITHUB_REPO")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| GITHUB_REPO.to_string());
    let current = env!("CARGO_PKG_VERSION");
    let local_commit = local_git_head();

    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .user_agent(format!("Catbot-V2/{current}"))
        .build()
        .map_err(internal)?;

    let releases_url = format!("https://api.github.com/repos/{repo}/releases?per_page=10");
    let rel_resp = client
        .get(&releases_url)
        .header("Accept", "application/vnd.github+json")
        .send()
        .await
        .map_err(|e| {
            (
                StatusCode::BAD_GATEWAY,
                Json(json!({ "error": format!("Could not reach GitHub: {e}") })),
            )
        })?;

    if !rel_resp.status().is_success() {
        return Err((
            StatusCode::BAD_GATEWAY,
            Json(json!({ "error": format!("GitHub answered HTTP {}", rel_resp.status()) })),
        ));
    }

    let releases: Vec<Value> = rel_resp.json().await.map_err(internal)?;
    let latest_rel = releases
        .into_iter()
        .find(|r| !r["draft"].as_bool().unwrap_or(false));

    let (release_info, release_newer) = if let Some(rel) = latest_rel {
        let tag = rel["tag_name"].as_str().unwrap_or("").to_string();
        let name = rel["name"].as_str().unwrap_or(&tag).to_string();
        let html_url = rel["html_url"]
            .as_str()
            .unwrap_or("")
            .to_string();
        let published_at = rel["published_at"].as_str().unwrap_or("").to_string();
        let prerelease = rel["prerelease"].as_bool().unwrap_or(false);
        let body = rel["body"].as_str().unwrap_or("").trim().to_string();
        let assets: Vec<Value> = rel["assets"]
            .as_array()
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .map(|a| {
                let aname = a["name"].as_str().unwrap_or("").to_string();
                let lower = aname.to_ascii_lowercase();
                let platform = if lower.ends_with(".apk") {
                    "android"
                } else if lower.contains("windows") || lower.ends_with(".exe") {
                    "windows"
                } else if lower.contains("linux") || lower.ends_with(".deb") || lower.ends_with(".appimage") {
                    "linux"
                } else {
                    "other"
                };
                json!({
                    "name": aname,
                    "platform": platform,
                    "size_bytes": a["size"].as_u64().unwrap_or(0),
                    "download_url": a["browser_download_url"].as_str().unwrap_or(""),
                })
            })
            .collect();
        let newer = !tag.is_empty() && is_newer_version(current, &tag);
        (
            Some(json!({
                "tag": tag,
                "name": name,
                "url": html_url,
                "published_at": published_at,
                "prerelease": prerelease,
                "notes": body.chars().take(600).collect::<String>(),
                "assets": assets,
            })),
            newer,
        )
    } else {
        (None, false)
    };

    // Also check GitHub main branch HEAD so source installs see new commits between tagged releases.
    let commit_url = format!("https://api.github.com/repos/{repo}/commits/main");
    let mut remote_commit: Option<Value> = None;
    let mut commits_behind = false;
    if let Ok(resp) = client
        .get(&commit_url)
        .header("Accept", "application/vnd.github+json")
        .send()
        .await
        && resp.status().is_success()
        && let Ok(v) = resp.json::<Value>().await
        && let Some(full_sha) = v["sha"].as_str()
    {
        let short = full_sha.chars().take(7).collect::<String>();
        let msg = v["commit"]["message"]
            .as_str()
            .unwrap_or("")
            .lines()
            .next()
            .unwrap_or("")
            .to_string();
        let date = v["commit"]["committer"]["date"]
            .as_str()
            .unwrap_or("")
            .to_string();
        if let Some(ref loc) = local_commit
            && !full_sha.starts_with(loc.as_str())
        {
            commits_behind = true;
        }
        remote_commit = Some(json!({
            "sha": short,
            "message": msg,
            "date": date,
            "url": v["html_url"].as_str().unwrap_or(""),
        }));
    }

    Ok(Json(json!({
        "ok": true,
        "repo": repo,
        "repo_url": format!("https://github.com/{repo}"),
        "releases_url": format!("https://github.com/{repo}/releases"),
        "current_version": current,
        "os": std::env::consts::OS,
        "arch": std::env::consts::ARCH,
        "local_commit": local_commit,
        "update_available": release_newer || commits_behind,
        "release_newer": release_newer,
        "commits_behind": commits_behind,
        "latest_release": release_info,
        "main_commit": remote_commit,
        "checked_at": chrono::Utc::now().to_rfc3339(),
    })))
}

#[derive(Deserialize, Default)]
struct SnapshotReq {
    #[serde(default)]
    note: String,
}

async fn create_snapshot(
    State(host): State<Arc<AssembledHost>>,
    Json(req): Json<SnapshotReq>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let snap = tokio::task::spawn_blocking(move || {
        let exe = std::env::current_exe().map_err(internal)?;
        let db = host
            .ledger
            .lock()
            .map_err(|_| internal("Database unavailable"))?
            .db_path()
            .map(std::path::Path::to_owned);
        let note = req.note.trim();
        host.update_manager
            .create_snapshot(
                env!("CARGO_PKG_VERSION"),
                Some(&exe),
                db.as_deref(),
                if note.is_empty() {
                    "Manual rollback snapshot"
                } else {
                    note
                },
            )
            .map_err(internal)
    })
    .await
    .map_err(internal)??;
    Ok(Json(json!({ "ok": true, "snapshot": snap })))
}

fn internal(err: impl std::fmt::Display) -> (StatusCode, Json<Value>) {
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        Json(json!({ "error": err.to_string() })),
    )
}

#[derive(Deserialize)]
struct RollbackReq {
    snapshot_id: String,
    #[serde(default)]
    restore_db: bool,
}

async fn rollback_snapshot(
    State(host): State<Arc<AssembledHost>>,
    Json(req): Json<RollbackReq>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    if req.restore_db {
        return Err((
            StatusCode::CONFLICT,
            Json(json!({
                "error": "Quit Catbot V2 and use scripts/go-back.sh to restore a database."
            })),
        ));
    }
    let res = tokio::task::spawn_blocking(move || {
        let exe = std::env::current_exe().map_err(internal)?;
        host.update_manager
            .rollback_to(&req.snapshot_id, Some(&exe), false, None)
            .map_err(|e| {
                (
                    StatusCode::BAD_REQUEST,
                    Json(json!({ "error": e.to_string() })),
                )
            })
    })
    .await
    .map_err(internal)??;
    Ok(Json(json!({ "ok": true, "rollback": res })))
}

async fn list_crashes(State(host): State<Arc<AssembledHost>>) -> Json<Value> {
    Json(json!({ "crashes": read_crashes(&host.home_dir) }))
}

async fn delete_crash(
    State(host): State<Arc<AssembledHost>>,
    Path(id): Path<String>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    if id.contains('/') || id.contains('\\') || id.contains("..") {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Invalid crash id." })),
        ));
    }
    let path = host.home_dir.join("crashes").join(format!("{id}.json"));
    if path.is_file() {
        let _ = std::fs::remove_file(path);
    }
    Ok(Json(json!({ "ok": true, "deleted": id })))
}

async fn clear_crashes(State(host): State<Arc<AssembledHost>>) -> Json<Value> {
    let dir = host.home_dir.join("crashes");
    if let Ok(rd) = std::fs::read_dir(&dir) {
        for entry in rd.flatten() {
            if entry.path().extension().and_then(|e| e.to_str()) == Some("json") {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }
    Json(json!({ "ok": true }))
}
