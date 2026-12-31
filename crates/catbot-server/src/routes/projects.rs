//! Project discovery, ownership and task routes shared by the home and paired doors.
use std::path::{Path as FsPath, PathBuf};
use std::sync::Arc;

use axum::{
    Json, Router,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    routing::{get, post},
};
use project_port::{DocStandardProfile, OwnerRef, ProjectRecord, ProjectWorkspacePort};
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::{AssembledHost, check_loopback_origin};

pub(super) fn router() -> Router<Arc<AssembledHost>> {
    Router::new()
        .route("/rpc/v1/projects", get(list_projects).post(save_project))
        .route(
            "/rpc/v1/projects/folder",
            get(list_projects_folder).put(set_projects_folder),
        )
        .route("/rpc/v1/projects/folder/browse", post(browse_projects_folder))
        .route("/rpc/v1/projects/{id}/owners", post(set_project_owner))
        .route(
            "/rpc/v1/projects/{id}/tasks",
            get(list_project_tasks).post(create_project_task),
        )
}

async fn list_projects(State(host): State<Arc<AssembledHost>>) -> Result<Json<Value>, StatusCode> {
    let projects = host
        .project_hub
        .list_projects()
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    Ok(Json(json!({ "projects": projects })))
}

fn is_excluded_project_dir_name(name: &str) -> bool {
    if name.starts_with('.') {
        return true;
    }
    let lower = name.to_ascii_lowercase();
    lower.ends_with("-key")
        || lower.ends_with("-keys")
        || lower.contains("android-key")
        || lower.contains("signing-key")
}

/// Purely read-only scan of immediate subdirectories in `projects_dir`, merged with saved
/// `ProjectRecord`s. Never creates or modifies any file on disk, and strictly excludes hidden
/// folders and signing-key directories.
pub fn scan_projects_folder(projects_dir: &FsPath, saved: &[ProjectRecord]) -> Vec<Value> {
    use std::collections::HashSet;

    let saved_paths: HashSet<&FsPath> = saved.iter().map(|p| p.root_path.as_path()).collect();
    let mut entries: Vec<(bool, String, Value)> = Vec::new();

    if let Ok(read_dir) = std::fs::read_dir(projects_dir) {
        for dir_entry in read_dir.flatten() {
            let path = dir_entry.path();
            if !dir_entry.file_type().is_ok_and(|t| t.is_dir()) {
                continue;
            }
            let Some(raw_name) = dir_entry.file_name().to_str().map(str::to_string) else {
                continue;
            };
            if is_excluded_project_dir_name(&raw_name) {
                continue;
            }
            if !saved_paths.contains(path.as_path()) {
                entries.push((
                    false,
                    raw_name.to_ascii_lowercase(),
                    json!({
                        "name": raw_name,
                        "root_path": path,
                        "saved": false,
                        "project": Value::Null,
                    }),
                ));
            }
        }
    }

    // Add saved projects once, including roots outside the scanned folder.
    for rec in saved {
        if !rec
            .root_path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(is_excluded_project_dir_name)
        {
            entries.push((
                true,
                rec.name.to_ascii_lowercase(),
                json!({
                    "name": rec.name,
                    "root_path": rec.root_path,
                    "saved": true,
                    "project": rec,
                }),
            ));
        }
    }

    entries.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    entries.into_iter().map(|(_, _, v)| v).collect()
}

async fn list_projects_folder(
    State(host): State<Arc<AssembledHost>>,
) -> Result<Json<Value>, StatusCode> {
    tokio::task::spawn_blocking(move || {
        let saved = host
            .project_hub
            .list_projects()
            .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
        let dir = host.projects_dir();
        let entries = scan_projects_folder(&dir, &saved);
        Ok(Json(json!({
            "projects_dir": dir,
            "entries": entries,
        })))
    })
    .await
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
}

#[derive(Deserialize)]
struct SetProjectsFolderBody {
    path: String,
}

async fn set_projects_folder(
    headers: HeaderMap,
    State(host): State<Arc<AssembledHost>>,
    Json(body): Json<SetProjectsFolderBody>,
) -> Result<Json<Value>, (StatusCode, String)> {
    check_loopback_origin(&headers).map_err(|s| (s, "forbidden origin".into()))?;
    tokio::task::spawn_blocking(move || {
        let clean = host
            .set_projects_dir(PathBuf::from(body.path.trim()))
            .map_err(|e| (StatusCode::BAD_REQUEST, e))?;
        let saved = host
            .project_hub
            .list_projects()
            .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        let entries = scan_projects_folder(&clean, &saved);
        Ok(Json(json!({
            "projects_dir": clean,
            "entries": entries,
        })))
    })
    .await
    .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
}

fn pick_folder_native(start: &FsPath, title: &str) -> Result<Option<String>, String> {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let initial = start.to_string_lossy().replace('\'', "''");
        let desc = title.replace('\'', "''");
        let script = format!(
            "Add-Type -AssemblyName System.Windows.Forms; \
             $d = New-Object System.Windows.Forms.FolderBrowserDialog; \
             $d.Description = '{desc}'; \
             $d.UseDescriptionForTitle = $true; \
             if (Test-Path '{initial}') {{ $d.SelectedPath = '{initial}' }}; \
             $owner = New-Object System.Windows.Forms.Form -Property @{{ TopMost = $true }}; \
             if ($d.ShowDialog($owner) -eq [System.Windows.Forms.DialogResult]::OK) {{ \
               [Console]::Out.Write($d.SelectedPath) \
             }}"
        );
        let out = std::process::Command::new("powershell.exe")
            .args(["-NoProfile", "-STA", "-Command", &script])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .map_err(|e| format!("Could not open Windows folder picker: {e}"))?;
        let picked = String::from_utf8_lossy(&out.stdout).trim().to_string();
        return Ok((!picked.is_empty()).then_some(picked));
    }
    #[cfg(target_os = "macos")]
    {
        let prompt = title.replace('"', "\\\"");
        let out = std::process::Command::new("osascript")
            .args(["-e", &format!("POSIX path of (choose folder with prompt \"{prompt}\")")])
            .output()
            .map_err(|e| format!("Could not open folder picker: {e}"))?;
        if !out.status.success() {
            return Ok(None);
        }
        let picked = String::from_utf8_lossy(&out.stdout).trim().trim_end_matches('/').to_string();
        return Ok((!picked.is_empty()).then_some(picked));
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let start_str = if start.is_dir() {
            start.to_string_lossy().to_string()
        } else {
            crate::assembly::current_user_home()
                .map(|h| h.to_string_lossy().to_string())
                .unwrap_or_else(|| "/".into())
        };
        if let Ok(out) = std::process::Command::new("kdialog")
            .args(["--title", title, "--getexistingdirectory", &start_str])
            .output()
        {
            if out.status.success() {
                let picked = String::from_utf8_lossy(&out.stdout).trim().to_string();
                return Ok((!picked.is_empty()).then_some(picked));
            }
            return Ok(None);
        }
        if let Ok(out) = std::process::Command::new("zenity")
            .args([
                "--file-selection",
                "--directory",
                &format!("--title={title}"),
                &format!("--filename={start_str}/"),
            ])
            .output()
        {
            if out.status.success() {
                let picked = String::from_utf8_lossy(&out.stdout).trim().to_string();
                return Ok((!picked.is_empty()).then_some(picked));
            }
            return Ok(None);
        }
        Err("No desktop folder picker found (kdialog/zenity); paste the folder path directly.".into())
    }
}

#[derive(Deserialize, Default)]
struct BrowseFolderBody {
    title: Option<String>,
    start: Option<String>,
}

async fn browse_projects_folder(
    headers: HeaderMap,
    State(host): State<Arc<AssembledHost>>,
    body: Option<Json<BrowseFolderBody>>,
) -> Result<Json<Value>, (StatusCode, String)> {
    check_loopback_origin(&headers).map_err(|s| (s, "forbidden origin".into()))?;
    let req = body.map(|Json(v)| v).unwrap_or_default();
    let title = req
        .title
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Select your Projects folder".into());
    let start = req
        .start
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .filter(|p| p.is_dir())
        .unwrap_or_else(|| host.projects_dir());
    let picked = tokio::task::spawn_blocking(move || pick_folder_native(&start, &title))
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({
        "cancelled": picked.is_none(),
        "path": picked,
    })))
}

#[derive(Deserialize)]
struct SaveProjectBody {
    name: String,
    root_path: PathBuf,
    #[serde(default)]
    doc_standard: Option<DocStandardProfile>,
}

async fn save_project(
    headers: HeaderMap,
    State(host): State<Arc<AssembledHost>>,
    Json(body): Json<SaveProjectBody>,
) -> Result<Json<Value>, (StatusCode, String)> {
    check_loopback_origin(&headers).map_err(|s| (s, "forbidden origin".into()))?;
    tokio::task::spawn_blocking(move || {
        let rec = host
            .project_hub
            .save_project(
                body.name,
                body.root_path,
                body.doc_standard.unwrap_or_default(),
            )
            .map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;

        // Index the project's docs automatically into its own memory bank.
        let bank_id = format!("project:{}", rec.project_id);
        let _ = host.memory_index.register_bank(
            &bank_id,
            &memory_index::BankScope::GlobalReadOnly,
            &rec.root_path,
        );
        let _ = host.memory_index.index_directory(&bank_id, &rec.root_path);

        host.publish(
            "project.saved",
            "project-hub",
            json!({ "project_id": rec.project_id, "name": rec.name }),
        );
        Ok(Json(json!({ "project": rec })))
    })
    .await
    .map_err(|_| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            "Project worker failed".to_string(),
        )
    })?
}

#[derive(Deserialize)]
struct SetOwnerBody {
    owner: OwnerRef,
    assigned: bool,
}

async fn set_project_owner(
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    State(host): State<Arc<AssembledHost>>,
    Json(body): Json<SetOwnerBody>,
) -> Result<Json<Value>, (StatusCode, String)> {
    check_loopback_origin(&headers).map_err(|s| (s, "forbidden origin".into()))?;
    let rec = host
        .project_hub
        .set_owner(id, body.owner, body.assigned)
        .map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
    Ok(Json(json!({ "project": rec })))
}

async fn list_project_tasks(
    Path(id): Path<Uuid>,
    State(host): State<Arc<AssembledHost>>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let tasks = host
        .project_hub
        .list_tasks(id)
        .map_err(|e| (StatusCode::NOT_FOUND, e.to_string()))?;
    Ok(Json(json!({ "tasks": tasks })))
}

#[derive(Deserialize)]
struct CreateTaskBody {
    title: String,
    #[serde(default)]
    assigned_bot: Option<String>,
}

async fn create_project_task(
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    State(host): State<Arc<AssembledHost>>,
    Json(body): Json<CreateTaskBody>,
) -> Result<Json<Value>, (StatusCode, String)> {
    check_loopback_origin(&headers).map_err(|s| (s, "forbidden origin".into()))?;
    let task = host
        .project_hub
        .create_task(id, body.title, body.assigned_bot)
        .map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
    Ok(Json(json!({ "task": task })))
}
