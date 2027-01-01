//! Unified file operations across Local Sync Folder, `rclone` (Proton Drive / Google / OneDrive),
//! native Google Drive REST v3, and native OneDrive Microsoft Graph v1.0.

use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};

use chrono::{DateTime, Utc};
use keys_port::KeyStorePort;
use serde_json::{Value, json};

use crate::detect::hide_window;
use crate::oauth::valid_access_token;
use crate::store::{
    AccessMode, CloudAccount, CloudDriveError, CloudEntry, CloudProvider, ConnectionMode,
};

pub const MAX_READ_BYTES: usize = 100 * 1024 * 1024;

pub async fn list_entries(
    account: &CloudAccount,
    path_or_id: &str,
    limit: usize,
    keys: &dyn KeyStorePort,
    http: &reqwest::Client,
) -> Result<Vec<CloudEntry>, CloudDriveError> {
    let lim = limit.clamp(1, 500);
    match account.mode {
        ConnectionMode::SyncFolder => {
            let root = sync_root(account)?;
            let rel = path_or_id.to_string();
            tokio::task::spawn_blocking(move || sync_list(&root, &rel, lim))
                .await
                .map_err(|e| CloudDriveError::Provider(e.to_string()))?
        }
        ConnectionMode::Rclone => {
            let remote = rclone_remote(account)?;
            let rel = path_or_id.to_string();
            tokio::task::spawn_blocking(move || rclone_list(&remote, &rel, lim))
                .await
                .map_err(|e| CloudDriveError::Provider(e.to_string()))?
        }
        ConnectionMode::Oauth => {
            let token = valid_access_token(account, keys, http).await?;
            match account.provider {
                CloudProvider::GoogleDrive => gdrive_list(&token, path_or_id, lim, http).await,
                CloudProvider::OneDrive => onedrive_list(&token, path_or_id, lim, http).await,
                CloudProvider::ProtonDrive => Err(CloudDriveError::InvalidConfig(
                    "Proton Drive uses rclone or local sync folder mode.".into(),
                )),
            }
        }
    }
}

pub async fn search_entries(
    account: &CloudAccount,
    query: &str,
    limit: usize,
    keys: &dyn KeyStorePort,
    http: &reqwest::Client,
) -> Result<Vec<CloudEntry>, CloudDriveError> {
    let q = query.trim();
    if q.is_empty() {
        return list_entries(account, "", limit, keys, http).await;
    }
    let lim = limit.clamp(1, 200);
    match account.mode {
        ConnectionMode::SyncFolder => {
            let root = sync_root(account)?;
            let q_owned = q.to_string();
            tokio::task::spawn_blocking(move || sync_search(&root, &q_owned, lim))
                .await
                .map_err(|e| CloudDriveError::Provider(e.to_string()))?
        }
        ConnectionMode::Rclone => {
            let remote = rclone_remote(account)?;
            let q_owned = q.to_string();
            tokio::task::spawn_blocking(move || rclone_search(&remote, &q_owned, lim))
                .await
                .map_err(|e| CloudDriveError::Provider(e.to_string()))?
        }
        ConnectionMode::Oauth => {
            let token = valid_access_token(account, keys, http).await?;
            match account.provider {
                CloudProvider::GoogleDrive => gdrive_search(&token, q, lim, http).await,
                CloudProvider::OneDrive => onedrive_search(&token, q, lim, http).await,
                CloudProvider::ProtonDrive => Err(CloudDriveError::InvalidConfig(
                    "Proton Drive uses rclone or local sync folder mode.".into(),
                )),
            }
        }
    }
}

pub async fn read_file_bytes(
    account: &CloudAccount,
    file_id_or_path: &str,
    keys: &dyn KeyStorePort,
    http: &reqwest::Client,
) -> Result<(String, String, Vec<u8>), CloudDriveError> {
    match account.mode {
        ConnectionMode::SyncFolder => {
            let root = sync_root(account)?;
            let rel = file_id_or_path.to_string();
            tokio::task::spawn_blocking(move || sync_read(&root, &rel))
                .await
                .map_err(|e| CloudDriveError::Provider(e.to_string()))?
        }
        ConnectionMode::Rclone => {
            let remote = rclone_remote(account)?;
            let rel = file_id_or_path.to_string();
            tokio::task::spawn_blocking(move || rclone_read(&remote, &rel))
                .await
                .map_err(|e| CloudDriveError::Provider(e.to_string()))?
        }
        ConnectionMode::Oauth => {
            let token = valid_access_token(account, keys, http).await?;
            match account.provider {
                CloudProvider::GoogleDrive => gdrive_read(&token, file_id_or_path, http).await,
                CloudProvider::OneDrive => onedrive_read(&token, file_id_or_path, http).await,
                CloudProvider::ProtonDrive => Err(CloudDriveError::InvalidConfig(
                    "Proton Drive uses rclone or local sync folder mode.".into(),
                )),
            }
        }
    }
}

pub async fn upload_file_bytes(
    account: &CloudAccount,
    folder_or_path: &str,
    filename: &str,
    bytes: Vec<u8>,
    keys: &dyn KeyStorePort,
    http: &reqwest::Client,
) -> Result<CloudEntry, CloudDriveError> {
    if account.access_mode != AccessMode::Write {
        return Err(CloudDriveError::ReadOnly);
    }
    if bytes.len() > MAX_READ_BYTES {
        return Err(CloudDriveError::InvalidConfig(
            "File exceeds 100 MB upload limit.".into(),
        ));
    }
    let clean_name = sanitize_filename(filename)?;
    match account.mode {
        ConnectionMode::SyncFolder => {
            let root = sync_root(account)?;
            let folder = folder_or_path.to_string();
            tokio::task::spawn_blocking(move || sync_upload(&root, &folder, &clean_name, &bytes))
                .await
                .map_err(|e| CloudDriveError::Provider(e.to_string()))?
        }
        ConnectionMode::Rclone => {
            let remote = rclone_remote(account)?;
            let folder = folder_or_path.to_string();
            tokio::task::spawn_blocking(move || rclone_upload(&remote, &folder, &clean_name, &bytes))
                .await
                .map_err(|e| CloudDriveError::Provider(e.to_string()))?
        }
        ConnectionMode::Oauth => {
            let token = valid_access_token(account, keys, http).await?;
            match account.provider {
                CloudProvider::GoogleDrive => {
                    gdrive_upload(&token, folder_or_path, &clean_name, bytes, http).await
                }
                CloudProvider::OneDrive => {
                    onedrive_upload(&token, folder_or_path, &clean_name, bytes, http).await
                }
                CloudProvider::ProtonDrive => Err(CloudDriveError::InvalidConfig(
                    "Proton Drive uses rclone or local sync folder mode.".into(),
                )),
            }
        }
    }
}

pub async fn create_folder(
    account: &CloudAccount,
    parent_or_path: &str,
    name: &str,
    keys: &dyn KeyStorePort,
    http: &reqwest::Client,
) -> Result<CloudEntry, CloudDriveError> {
    if account.access_mode != AccessMode::Write {
        return Err(CloudDriveError::ReadOnly);
    }
    let clean_name = sanitize_filename(name)?;
    match account.mode {
        ConnectionMode::SyncFolder => {
            let root = sync_root(account)?;
            let parent = parent_or_path.to_string();
            tokio::task::spawn_blocking(move || sync_mkdir(&root, &parent, &clean_name))
                .await
                .map_err(|e| CloudDriveError::Provider(e.to_string()))?
        }
        ConnectionMode::Rclone => {
            let remote = rclone_remote(account)?;
            let parent = parent_or_path.to_string();
            tokio::task::spawn_blocking(move || rclone_mkdir(&remote, &parent, &clean_name))
                .await
                .map_err(|e| CloudDriveError::Provider(e.to_string()))?
        }
        ConnectionMode::Oauth => {
            let token = valid_access_token(account, keys, http).await?;
            match account.provider {
                CloudProvider::GoogleDrive => {
                    gdrive_mkdir(&token, parent_or_path, &clean_name, http).await
                }
                CloudProvider::OneDrive => {
                    onedrive_mkdir(&token, parent_or_path, &clean_name, http).await
                }
                CloudProvider::ProtonDrive => Err(CloudDriveError::InvalidConfig(
                    "Proton Drive uses rclone or local sync folder mode.".into(),
                )),
            }
        }
    }
}

// ============================================================================
// Sync Folder backend (safe root-confined filesystem)
// ============================================================================

fn sync_root(account: &CloudAccount) -> Result<PathBuf, CloudDriveError> {
    let raw = account
        .config
        .local_path
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| CloudDriveError::InvalidConfig("Missing local sync folder path.".into()))?;
    let p = PathBuf::from(raw);
    if !p.is_dir() {
        return Err(CloudDriveError::Provider(format!(
            "Sync folder does not exist on this PC: {}",
            p.display()
        )));
    }
    Ok(p)
}

pub fn safe_join(root: &Path, rel: &str) -> Result<PathBuf, CloudDriveError> {
    let trimmed = rel.trim().trim_start_matches(['/', '\\']);
    let mut out = root.to_path_buf();
    if trimmed.is_empty() {
        return Ok(out);
    }
    for comp in Path::new(trimmed).components() {
        match comp {
            Component::Normal(part) => out.push(part),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(CloudDriveError::InvalidConfig(format!(
                    "refused path outside drive root: {rel}"
                )));
            }
        }
    }
    Ok(out)
}

fn rel_string(root: &Path, full: &Path) -> String {
    full.strip_prefix(root)
        .unwrap_or(full)
        .to_string_lossy()
        .replace('\\', "/")
}

fn sync_list(root: &Path, rel: &str, limit: usize) -> Result<Vec<CloudEntry>, CloudDriveError> {
    let dir = safe_join(root, rel)?;
    if !dir.is_dir() {
        return Err(CloudDriveError::NotFound(format!("folder '{rel}' not found")));
    }
    let mut entries = Vec::new();
    for item in std::fs::read_dir(&dir)? {
        let Ok(de) = item else { continue };
        let name = de.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        let path = de.path();
        let Ok(meta) = de.metadata() else { continue };
        let is_folder = meta.is_dir();
        let rel_path = rel_string(root, &path);
        let modified = meta
            .modified()
            .ok()
            .map(|t| DateTime::<Utc>::from(t).to_rfc3339());
        entries.push(CloudEntry {
            id: rel_path.clone(),
            name: name.clone(),
            path: rel_path,
            is_folder,
            size_bytes: (!is_folder).then_some(meta.len()),
            modified_at: modified,
            mime_type: (!is_folder).then(|| guess_mime(&name)),
            web_url: None,
        });
    }
    entries.sort_by(|a, b| {
        b.is_folder
            .cmp(&a.is_folder)
            .then_with(|| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()))
    });
    entries.truncate(limit);
    Ok(entries)
}

fn sync_search(root: &Path, query: &str, limit: usize) -> Result<Vec<CloudEntry>, CloudDriveError> {
    let needle = query.to_ascii_lowercase();
    let mut out = Vec::new();
    let mut stack = vec![(root.to_path_buf(), 0usize)];
    let mut visited = 0usize;
    while let Some((dir, depth)) = stack.pop() {
        if out.len() >= limit || visited > 6000 || depth > 8 {
            continue;
        }
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        for item in rd.flatten() {
            visited += 1;
            if out.len() >= limit || visited > 6000 {
                break;
            }
            let name = item.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') {
                continue;
            }
            let p = item.path();
            let Ok(meta) = item.metadata() else { continue };
            let is_folder = meta.is_dir();
            if name.to_ascii_lowercase().contains(&needle) {
                let rel_path = rel_string(root, &p);
                let modified = meta
                    .modified()
                    .ok()
                    .map(|t| DateTime::<Utc>::from(t).to_rfc3339());
                out.push(CloudEntry {
                    id: rel_path.clone(),
                    name: name.clone(),
                    path: rel_path,
                    is_folder,
                    size_bytes: (!is_folder).then_some(meta.len()),
                    modified_at: modified,
                    mime_type: (!is_folder).then(|| guess_mime(&name)),
                    web_url: None,
                });
            }
            if is_folder {
                stack.push((p, depth + 1));
            }
        }
    }
    Ok(out)
}

fn sync_read(root: &Path, rel: &str) -> Result<(String, String, Vec<u8>), CloudDriveError> {
    let p = safe_join(root, rel)?;
    if !p.is_file() {
        return Err(CloudDriveError::NotFound(format!("file '{rel}' not found")));
    }
    let meta = std::fs::metadata(&p)?;
    if meta.len() as usize > MAX_READ_BYTES {
        return Err(CloudDriveError::InvalidConfig(
            "File is larger than 100 MB.".into(),
        ));
    }
    let name = p
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("file")
        .to_string();
    let bytes = std::fs::read(&p)?;
    Ok((name.clone(), guess_mime(&name), bytes))
}

fn sync_upload(
    root: &Path,
    folder: &str,
    filename: &str,
    bytes: &[u8],
) -> Result<CloudEntry, CloudDriveError> {
    let dir = safe_join(root, folder)?;
    std::fs::create_dir_all(&dir)?;
    let target = dir.join(filename);
    std::fs::write(&target, bytes)?;
    let rel_path = rel_string(root, &target);
    Ok(CloudEntry {
        id: rel_path.clone(),
        name: filename.to_string(),
        path: rel_path,
        is_folder: false,
        size_bytes: Some(bytes.len() as u64),
        modified_at: Some(Utc::now().to_rfc3339()),
        mime_type: Some(guess_mime(filename)),
        web_url: None,
    })
}

fn sync_mkdir(root: &Path, parent: &str, name: &str) -> Result<CloudEntry, CloudDriveError> {
    let dir = safe_join(root, parent)?.join(name);
    std::fs::create_dir_all(&dir)?;
    let rel_path = rel_string(root, &dir);
    Ok(CloudEntry {
        id: rel_path.clone(),
        name: name.to_string(),
        path: rel_path,
        is_folder: true,
        size_bytes: None,
        modified_at: Some(Utc::now().to_rfc3339()),
        mime_type: None,
        web_url: None,
    })
}

// ============================================================================
// rclone backend (Proton Drive native E2EE + Google Drive / OneDrive remotes)
// ============================================================================

fn rclone_remote(account: &CloudAccount) -> Result<String, CloudDriveError> {
    let name = account
        .config
        .remote_name
        .as_deref()
        .map(str::trim)
        .map(|s| s.trim_end_matches(':'))
        .filter(|s| !s.is_empty())
        .ok_or_else(|| CloudDriveError::InvalidConfig("Missing rclone remote name.".into()))?;
    if !name
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
    {
        return Err(CloudDriveError::InvalidConfig(format!(
            "Invalid rclone remote name '{name}'."
        )));
    }
    Ok(name.to_string())
}

fn rclone_target(remote: &str, rel: &str) -> Result<String, CloudDriveError> {
    let clean = rel.trim().trim_start_matches(['/', '\\']);
    if clean.split(['/', '\\']).any(|seg| seg == "..") {
        return Err(CloudDriveError::InvalidConfig(format!(
            "refused path traversal in '{rel}'"
        )));
    }
    Ok(if clean.is_empty() {
        format!("{remote}:")
    } else {
        format!("{remote}:{clean}")
    })
}

fn rclone_list(remote: &str, rel: &str, limit: usize) -> Result<Vec<CloudEntry>, CloudDriveError> {
    let target = rclone_target(remote, rel)?;
    let mut cmd = Command::new("rclone");
    cmd.args(["lsjson", &target]);
    hide_window(&mut cmd);
    let out = cmd.output().map_err(|e| {
        CloudDriveError::Provider(format!(
            "Could not run `rclone` (is it installed and on PATH?): {e}"
        ))
    })?;
    if !out.status.success() {
        return Err(CloudDriveError::Provider(
            String::from_utf8_lossy(&out.stderr).trim().to_string(),
        ));
    }
    let items: Vec<Value> = serde_json::from_slice(&out.stdout)
        .map_err(|e| CloudDriveError::Provider(format!("bad rclone lsjson output: {e}")))?;
    let base = rel.trim().trim_matches('/');
    let mut entries: Vec<CloudEntry> = items
        .into_iter()
        .filter_map(|v| {
            let name = v["Name"].as_str()?.to_string();
            let is_dir = v["IsDir"].as_bool().unwrap_or(false);
            let path = if base.is_empty() {
                name.clone()
            } else {
                format!("{base}/{name}")
            };
            Some(CloudEntry {
                id: path.clone(),
                name: name.clone(),
                path,
                is_folder: is_dir,
                size_bytes: (!is_dir).then(|| v["Size"].as_u64().unwrap_or(0)),
                modified_at: v["ModTime"].as_str().map(str::to_string),
                mime_type: v["MimeType"]
                    .as_str()
                    .map(str::to_string)
                    .or_else(|| (!is_dir).then(|| guess_mime(&name))),
                web_url: None,
            })
        })
        .collect();
    entries.sort_by(|a, b| {
        b.is_folder
            .cmp(&a.is_folder)
            .then_with(|| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()))
    });
    entries.truncate(limit);
    Ok(entries)
}

fn rclone_search(remote: &str, query: &str, limit: usize) -> Result<Vec<CloudEntry>, CloudDriveError> {
    let target = format!("{remote}:");
    let mut cmd = Command::new("rclone");
    cmd.args([
        "lsjson",
        &target,
        "--recursive",
        "--max-depth",
        "4",
        "--include",
        &format!("*{query}*"),
        "--ignore-case",
    ]);
    hide_window(&mut cmd);
    let out = cmd.output().map_err(|e| {
        CloudDriveError::Provider(format!("Could not run `rclone` for search: {e}"))
    })?;
    if !out.status.success() {
        return Err(CloudDriveError::Provider(
            String::from_utf8_lossy(&out.stderr).trim().to_string(),
        ));
    }
    let items: Vec<Value> = serde_json::from_slice(&out.stdout).unwrap_or_default();
    let mut entries: Vec<CloudEntry> = items
        .into_iter()
        .take(limit)
        .filter_map(|v| {
            let name = v["Name"].as_str()?.to_string();
            let path = v["Path"].as_str().unwrap_or(&name).to_string();
            let is_dir = v["IsDir"].as_bool().unwrap_or(false);
            Some(CloudEntry {
                id: path.clone(),
                name: name.clone(),
                path,
                is_folder: is_dir,
                size_bytes: (!is_dir).then(|| v["Size"].as_u64().unwrap_or(0)),
                modified_at: v["ModTime"].as_str().map(str::to_string),
                mime_type: v["MimeType"]
                    .as_str()
                    .map(str::to_string)
                    .or_else(|| (!is_dir).then(|| guess_mime(&name))),
                web_url: None,
            })
        })
        .collect();
    entries.truncate(limit);
    Ok(entries)
}

fn rclone_read(remote: &str, rel: &str) -> Result<(String, String, Vec<u8>), CloudDriveError> {
    let target = rclone_target(remote, rel)?;
    let mut cmd = Command::new("rclone");
    cmd.args(["cat", &target]);
    hide_window(&mut cmd);
    let out = cmd
        .output()
        .map_err(|e| CloudDriveError::Provider(format!("Could not run `rclone cat`: {e}")))?;
    if !out.status.success() {
        return Err(CloudDriveError::Provider(
            String::from_utf8_lossy(&out.stderr).trim().to_string(),
        ));
    }
    if out.stdout.len() > MAX_READ_BYTES {
        return Err(CloudDriveError::InvalidConfig(
            "File is larger than 100 MB.".into(),
        ));
    }
    let name = Path::new(rel)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("file")
        .to_string();
    Ok((name.clone(), guess_mime(&name), out.stdout))
}

fn rclone_upload(
    remote: &str,
    folder: &str,
    filename: &str,
    bytes: &[u8],
) -> Result<CloudEntry, CloudDriveError> {
    let base = folder.trim().trim_matches('/');
    let rel = if base.is_empty() {
        filename.to_string()
    } else {
        format!("{base}/{filename}")
    };
    let target = rclone_target(remote, &rel)?;
    let mut cmd = Command::new("rclone");
    cmd.args(["rcat", &target])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    hide_window(&mut cmd);
    let mut child = cmd
        .spawn()
        .map_err(|e| CloudDriveError::Provider(format!("Could not run `rclone rcat`: {e}")))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(bytes)?;
    }
    let out = child.wait_with_output()?;
    if !out.status.success() {
        return Err(CloudDriveError::Provider(
            String::from_utf8_lossy(&out.stderr).trim().to_string(),
        ));
    }
    Ok(CloudEntry {
        id: rel.clone(),
        name: filename.to_string(),
        path: rel,
        is_folder: false,
        size_bytes: Some(bytes.len() as u64),
        modified_at: Some(Utc::now().to_rfc3339()),
        mime_type: Some(guess_mime(filename)),
        web_url: None,
    })
}

fn rclone_mkdir(remote: &str, parent: &str, name: &str) -> Result<CloudEntry, CloudDriveError> {
    let base = parent.trim().trim_matches('/');
    let rel = if base.is_empty() {
        name.to_string()
    } else {
        format!("{base}/{name}")
    };
    let target = rclone_target(remote, &rel)?;
    let mut cmd = Command::new("rclone");
    cmd.args(["mkdir", &target]);
    hide_window(&mut cmd);
    let out = cmd
        .output()
        .map_err(|e| CloudDriveError::Provider(format!("Could not run `rclone mkdir`: {e}")))?;
    if !out.status.success() {
        return Err(CloudDriveError::Provider(
            String::from_utf8_lossy(&out.stderr).trim().to_string(),
        ));
    }
    Ok(CloudEntry {
        id: rel.clone(),
        name: name.to_string(),
        path: rel,
        is_folder: true,
        size_bytes: None,
        modified_at: Some(Utc::now().to_rfc3339()),
        mime_type: None,
        web_url: None,
    })
}

// ============================================================================
// Google Drive REST v3 backend (native OAuth2)
// ============================================================================

async fn gdrive_list(
    token: &str,
    folder_id: &str,
    limit: usize,
    http: &reqwest::Client,
) -> Result<Vec<CloudEntry>, CloudDriveError> {
    let parent = if folder_id.trim().is_empty() {
        "root"
    } else {
        folder_id.trim()
    };
    let q = format!("'{}' in parents and trashed = false", parent.replace('\'', "\\'"));
    let resp = http
        .get("https://www.googleapis.com/drive/v3/files")
        .bearer_auth(token)
        .query(&[
            ("q", q.as_str()),
            ("pageSize", &limit.min(200).to_string()),
            ("orderBy", "folder,name"),
            (
                "fields",
                "files(id,name,mimeType,size,modifiedTime,webViewLink)",
            ),
            ("supportsAllDrives", "true"),
            ("includeItemsFromAllDrives", "true"),
        ])
        .send()
        .await
        .map_err(|e| CloudDriveError::Provider(format!("Google Drive request failed: {e}")))?;
    parse_gdrive_files(resp).await
}

async fn gdrive_search(
    token: &str,
    query: &str,
    limit: usize,
    http: &reqwest::Client,
) -> Result<Vec<CloudEntry>, CloudDriveError> {
    let safe = query.replace('\'', "\\'");
    let q = format!("name contains '{safe}' and trashed = false");
    let resp = http
        .get("https://www.googleapis.com/drive/v3/files")
        .bearer_auth(token)
        .query(&[
            ("q", q.as_str()),
            ("pageSize", &limit.min(100).to_string()),
            ("orderBy", "modifiedTime desc"),
            (
                "fields",
                "files(id,name,mimeType,size,modifiedTime,webViewLink)",
            ),
            ("supportsAllDrives", "true"),
            ("includeItemsFromAllDrives", "true"),
        ])
        .send()
        .await
        .map_err(|e| CloudDriveError::Provider(format!("Google Drive search failed: {e}")))?;
    parse_gdrive_files(resp).await
}

async fn parse_gdrive_files(resp: reqwest::Response) -> Result<Vec<CloudEntry>, CloudDriveError> {
    let status = resp.status();
    let val: Value = resp
        .json()
        .await
        .map_err(|e| CloudDriveError::Provider(format!("Google Drive JSON error: {e}")))?;
    if !status.is_success() {
        let msg = val["error"]["message"]
            .as_str()
            .unwrap_or("Google Drive API error");
        return Err(CloudDriveError::Provider(format!("HTTP {status}: {msg}")));
    }
    let files = val["files"].as_array().cloned().unwrap_or_default();
    Ok(files
        .into_iter()
        .filter_map(|f| {
            let id = f["id"].as_str()?.to_string();
            let name = f["name"].as_str()?.to_string();
            let mime = f["mimeType"].as_str().map(str::to_string);
            let is_folder = mime.as_deref() == Some("application/vnd.google-apps.folder");
            let size = f["size"]
                .as_str()
                .and_then(|s| s.parse::<u64>().ok())
                .or_else(|| f["size"].as_u64());
            Some(CloudEntry {
                id: id.clone(),
                name,
                path: id,
                is_folder,
                size_bytes: (!is_folder).then_some(size).flatten(),
                modified_at: f["modifiedTime"].as_str().map(str::to_string),
                mime_type: mime,
                web_url: f["webViewLink"].as_str().map(str::to_string),
            })
        })
        .collect())
}

async fn gdrive_read(
    token: &str,
    file_id: &str,
    http: &reqwest::Client,
) -> Result<(String, String, Vec<u8>), CloudDriveError> {
    let meta_url = format!("https://www.googleapis.com/drive/v3/files/{file_id}");
    let meta: Value = http
        .get(&meta_url)
        .bearer_auth(token)
        .query(&[("fields", "name,mimeType,size"), ("supportsAllDrives", "true")])
        .send()
        .await
        .map_err(|e| CloudDriveError::Provider(e.to_string()))?
        .json()
        .await
        .map_err(|e| CloudDriveError::Provider(e.to_string()))?;
    let name = meta["name"].as_str().unwrap_or("drive-file").to_string();
    let mime = meta["mimeType"]
        .as_str()
        .unwrap_or("application/octet-stream")
        .to_string();

    // Export Google Docs / Sheets / Slides cleanly into readable formats.
    let (resp, out_name, out_mime) = if mime == "application/vnd.google-apps.document" {
        let r = http
            .get(format!("{meta_url}/export"))
            .bearer_auth(token)
            .query(&[("mimeType", "text/markdown")])
            .send()
            .await
            .map_err(|e| CloudDriveError::Provider(e.to_string()))?;
        (r, format!("{name}.md"), "text/markdown".into())
    } else if mime == "application/vnd.google-apps.spreadsheet" {
        let r = http
            .get(format!("{meta_url}/export"))
            .bearer_auth(token)
            .query(&[("mimeType", "text/csv")])
            .send()
            .await
            .map_err(|e| CloudDriveError::Provider(e.to_string()))?;
        (r, format!("{name}.csv"), "text/csv".into())
    } else if mime == "application/vnd.google-apps.presentation" {
        let r = http
            .get(format!("{meta_url}/export"))
            .bearer_auth(token)
            .query(&[("mimeType", "application/pdf")])
            .send()
            .await
            .map_err(|e| CloudDriveError::Provider(e.to_string()))?;
        (r, format!("{name}.pdf"), "application/pdf".into())
    } else {
        let r = http
            .get(&meta_url)
            .bearer_auth(token)
            .query(&[("alt", "media"), ("supportsAllDrives", "true")])
            .send()
            .await
            .map_err(|e| CloudDriveError::Provider(e.to_string()))?;
        (r, name, mime)
    };

    if !resp.status().is_success() {
        return Err(CloudDriveError::Provider(format!(
            "Google Drive download failed (HTTP {})",
            resp.status()
        )));
    }
    let bytes = resp
        .bytes()
        .await
        .map_err(|e| CloudDriveError::Provider(e.to_string()))?
        .to_vec();
    Ok((out_name, out_mime, bytes))
}

async fn gdrive_upload(
    token: &str,
    folder_id: &str,
    filename: &str,
    bytes: Vec<u8>,
    http: &reqwest::Client,
) -> Result<CloudEntry, CloudDriveError> {
    let mut meta = json!({ "name": filename });
    if !folder_id.trim().is_empty() && folder_id.trim() != "root" {
        meta["parents"] = json!([folder_id.trim()]);
    }
    let mime = guess_mime(filename);
    let boundary = format!("catbot_{}", uuid::Uuid::new_v4().simple());
    let mut body = Vec::new();
    body.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Type: application/json; charset=UTF-8\r\n\r\n{}\r\n--{boundary}\r\nContent-Type: {mime}\r\n\r\n",
            meta
        )
        .as_bytes(),
    );
    body.extend_from_slice(&bytes);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());

    let resp = http
        .post("https://www.googleapis.com/upload/drive/v3/files?uploadType=multipart&fields=id,name,mimeType,size,modifiedTime,webViewLink")
        .bearer_auth(token)
        .header(
            reqwest::header::CONTENT_TYPE,
            format!("multipart/related; boundary={boundary}"),
        )
        .body(body)
        .send()
        .await
        .map_err(|e| CloudDriveError::Provider(e.to_string()))?;
    if !resp.status().is_success() {
        return Err(CloudDriveError::Provider(format!(
            "Google Drive upload failed (HTTP {})",
            resp.status()
        )));
    }
    let f: Value = resp
        .json()
        .await
        .map_err(|e| CloudDriveError::Provider(e.to_string()))?;
    let id = f["id"].as_str().unwrap_or_default().to_string();
    Ok(CloudEntry {
        id: id.clone(),
        name: f["name"].as_str().unwrap_or(filename).to_string(),
        path: id,
        is_folder: false,
        size_bytes: Some(bytes.len() as u64),
        modified_at: f["modifiedTime"].as_str().map(str::to_string),
        mime_type: Some(mime),
        web_url: f["webViewLink"].as_str().map(str::to_string),
    })
}

async fn gdrive_mkdir(
    token: &str,
    parent_id: &str,
    name: &str,
    http: &reqwest::Client,
) -> Result<CloudEntry, CloudDriveError> {
    let mut meta = json!({
        "name": name,
        "mimeType": "application/vnd.google-apps.folder"
    });
    if !parent_id.trim().is_empty() && parent_id.trim() != "root" {
        meta["parents"] = json!([parent_id.trim()]);
    }
    let resp = http
        .post("https://www.googleapis.com/drive/v3/files?fields=id,name,modifiedTime,webViewLink")
        .bearer_auth(token)
        .json(&meta)
        .send()
        .await
        .map_err(|e| CloudDriveError::Provider(e.to_string()))?;
    if !resp.status().is_success() {
        return Err(CloudDriveError::Provider(format!(
            "Google Drive create folder failed (HTTP {})",
            resp.status()
        )));
    }
    let f: Value = resp
        .json()
        .await
        .map_err(|e| CloudDriveError::Provider(e.to_string()))?;
    let id = f["id"].as_str().unwrap_or_default().to_string();
    Ok(CloudEntry {
        id: id.clone(),
        name: f["name"].as_str().unwrap_or(name).to_string(),
        path: id,
        is_folder: true,
        size_bytes: None,
        modified_at: f["modifiedTime"].as_str().map(str::to_string),
        mime_type: Some("application/vnd.google-apps.folder".into()),
        web_url: f["webViewLink"].as_str().map(str::to_string),
    })
}

// ============================================================================
// OneDrive Microsoft Graph v1.0 backend (native OAuth2)
// ============================================================================

async fn onedrive_list(
    token: &str,
    item_id: &str,
    limit: usize,
    http: &reqwest::Client,
) -> Result<Vec<CloudEntry>, CloudDriveError> {
    let url = if item_id.trim().is_empty() || item_id.trim() == "root" {
        "https://graph.microsoft.com/v1.0/me/drive/root/children".to_string()
    } else {
        format!(
            "https://graph.microsoft.com/v1.0/me/drive/items/{}/children",
            item_id.trim()
        )
    };
    let resp = http
        .get(&url)
        .bearer_auth(token)
        .query(&[("$top", &limit.min(200).to_string())])
        .send()
        .await
        .map_err(|e| CloudDriveError::Provider(format!("OneDrive request failed: {e}")))?;
    parse_onedrive_items(resp).await
}

async fn onedrive_search(
    token: &str,
    query: &str,
    limit: usize,
    http: &reqwest::Client,
) -> Result<Vec<CloudEntry>, CloudDriveError> {
    let safe = query.replace('\'', "''");
    let url = format!("https://graph.microsoft.com/v1.0/me/drive/root/search(q='{safe}')");
    let resp = http
        .get(&url)
        .bearer_auth(token)
        .query(&[("$top", &limit.min(100).to_string())])
        .send()
        .await
        .map_err(|e| CloudDriveError::Provider(format!("OneDrive search failed: {e}")))?;
    parse_onedrive_items(resp).await
}

async fn parse_onedrive_items(resp: reqwest::Response) -> Result<Vec<CloudEntry>, CloudDriveError> {
    let status = resp.status();
    let val: Value = resp
        .json()
        .await
        .map_err(|e| CloudDriveError::Provider(format!("OneDrive JSON error: {e}")))?;
    if !status.is_success() {
        let msg = val["error"]["message"]
            .as_str()
            .unwrap_or("OneDrive Graph API error");
        return Err(CloudDriveError::Provider(format!("HTTP {status}: {msg}")));
    }
    let items = val["value"].as_array().cloned().unwrap_or_default();
    let mut entries: Vec<CloudEntry> = items
        .into_iter()
        .filter_map(|f| {
            let id = f["id"].as_str()?.to_string();
            let name = f["name"].as_str()?.to_string();
            let is_folder = f.get("folder").is_some();
            let mime = f["file"]["mimeType"]
                .as_str()
                .map(str::to_string)
                .or_else(|| (!is_folder).then(|| guess_mime(&name)));
            Some(CloudEntry {
                id: id.clone(),
                name,
                path: id,
                is_folder,
                size_bytes: (!is_folder).then(|| f["size"].as_u64()).flatten(),
                modified_at: f["lastModifiedDateTime"].as_str().map(str::to_string),
                mime_type: mime,
                web_url: f["webUrl"].as_str().map(str::to_string),
            })
        })
        .collect();
    entries.sort_by(|a, b| {
        b.is_folder
            .cmp(&a.is_folder)
            .then_with(|| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()))
    });
    Ok(entries)
}

async fn onedrive_read(
    token: &str,
    item_id: &str,
    http: &reqwest::Client,
) -> Result<(String, String, Vec<u8>), CloudDriveError> {
    let meta_url = format!(
        "https://graph.microsoft.com/v1.0/me/drive/items/{}",
        item_id.trim()
    );
    let meta: Value = http
        .get(&meta_url)
        .bearer_auth(token)
        .send()
        .await
        .map_err(|e| CloudDriveError::Provider(e.to_string()))?
        .json()
        .await
        .map_err(|e| CloudDriveError::Provider(e.to_string()))?;
    let name = meta["name"].as_str().unwrap_or("onedrive-file").to_string();
    let mime = meta["file"]["mimeType"]
        .as_str()
        .map(str::to_string)
        .unwrap_or_else(|| guess_mime(&name));

    let resp = http
        .get(format!("{meta_url}/content"))
        .bearer_auth(token)
        .send()
        .await
        .map_err(|e| CloudDriveError::Provider(e.to_string()))?;
    if !resp.status().is_success() {
        return Err(CloudDriveError::Provider(format!(
            "OneDrive download failed (HTTP {})",
            resp.status()
        )));
    }
    let bytes = resp
        .bytes()
        .await
        .map_err(|e| CloudDriveError::Provider(e.to_string()))?
        .to_vec();
    Ok((name, mime, bytes))
}

async fn onedrive_upload(
    token: &str,
    parent_id: &str,
    filename: &str,
    bytes: Vec<u8>,
    http: &reqwest::Client,
) -> Result<CloudEntry, CloudDriveError> {
    let url = if parent_id.trim().is_empty() || parent_id.trim() == "root" {
        format!(
            "https://graph.microsoft.com/v1.0/me/drive/root:/{filename}:/content"
        )
    } else {
        format!(
            "https://graph.microsoft.com/v1.0/me/drive/items/{}:/{filename}:/content",
            parent_id.trim()
        )
    };
    let resp = http
        .put(&url)
        .bearer_auth(token)
        .header(reqwest::header::CONTENT_TYPE, guess_mime(filename))
        .body(bytes.clone())
        .send()
        .await
        .map_err(|e| CloudDriveError::Provider(e.to_string()))?;
    if !resp.status().is_success() {
        return Err(CloudDriveError::Provider(format!(
            "OneDrive upload failed (HTTP {})",
            resp.status()
        )));
    }
    let f: Value = resp
        .json()
        .await
        .map_err(|e| CloudDriveError::Provider(e.to_string()))?;
    let id = f["id"].as_str().unwrap_or_default().to_string();
    Ok(CloudEntry {
        id: id.clone(),
        name: f["name"].as_str().unwrap_or(filename).to_string(),
        path: id,
        is_folder: false,
        size_bytes: Some(bytes.len() as u64),
        modified_at: f["lastModifiedDateTime"].as_str().map(str::to_string),
        mime_type: Some(guess_mime(filename)),
        web_url: f["webUrl"].as_str().map(str::to_string),
    })
}

async fn onedrive_mkdir(
    token: &str,
    parent_id: &str,
    name: &str,
    http: &reqwest::Client,
) -> Result<CloudEntry, CloudDriveError> {
    let url = if parent_id.trim().is_empty() || parent_id.trim() == "root" {
        "https://graph.microsoft.com/v1.0/me/drive/root/children".to_string()
    } else {
        format!(
            "https://graph.microsoft.com/v1.0/me/drive/items/{}/children",
            parent_id.trim()
        )
    };
    let resp = http
        .post(&url)
        .bearer_auth(token)
        .json(&json!({
            "name": name,
            "folder": {},
            "@microsoft.graph.conflictBehavior": "rename"
        }))
        .send()
        .await
        .map_err(|e| CloudDriveError::Provider(e.to_string()))?;
    if !resp.status().is_success() {
        return Err(CloudDriveError::Provider(format!(
            "OneDrive create folder failed (HTTP {})",
            resp.status()
        )));
    }
    let f: Value = resp
        .json()
        .await
        .map_err(|e| CloudDriveError::Provider(e.to_string()))?;
    let id = f["id"].as_str().unwrap_or_default().to_string();
    Ok(CloudEntry {
        id: id.clone(),
        name: f["name"].as_str().unwrap_or(name).to_string(),
        path: id,
        is_folder: true,
        size_bytes: None,
        modified_at: f["lastModifiedDateTime"].as_str().map(str::to_string),
        mime_type: None,
        web_url: f["webUrl"].as_str().map(str::to_string),
    })
}

fn sanitize_filename(name: &str) -> Result<String, CloudDriveError> {
    let clean = name.trim();
    if clean.is_empty()
        || clean == "."
        || clean == ".."
        || clean.contains('/')
        || clean.contains('\\')
        || clean.contains('\0')
    {
        return Err(CloudDriveError::InvalidConfig(format!(
            "Invalid file or folder name: '{name}'"
        )));
    }
    Ok(clean.to_string())
}

pub fn guess_mime(filename: &str) -> String {
    let ext = Path::new(filename)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match ext.as_str() {
        "md" | "markdown" => "text/markdown",
        "txt" | "log" | "rs" | "js" | "ts" | "py" | "toml" | "yaml" | "yml" => "text/plain",
        "json" => "application/json",
        "csv" => "text/csv",
        "pdf" => "application/pdf",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "svg" => "image/svg+xml",
        "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        "pptx" => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        "zip" => "application/zip",
        _ => "application/octet-stream",
    }
    .to_string()
}
