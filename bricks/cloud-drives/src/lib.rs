//! Cloud Drives LEGO Brick (`cloud.drives/v1`): unified connector for **Google Drive**,
//! **Proton Drive**, and **OneDrive** supporting native OAuth2 PKCE (Google Drive & OneDrive),
//! `rclone` E2EE remotes (Proton Drive, Google Drive, OneDrive), and auto-detected local sync folders.

pub mod backends;
pub mod detect;
pub mod oauth;
pub mod store;
pub mod tools;

use std::sync::{Arc, Mutex};

use chrono::Utc;
use keys_port::KeyStorePort;
use serde::Deserialize;
use serde_json::{Value, json};
use sql_ledger::SqlLedger;
use uuid::Uuid;

pub use detect::{DetectionReport, detect_local_drives};
pub use store::{
    AccessMode, AccountConfig, CloudAccount, CloudDriveError, CloudDriveStore, CloudEntry,
    CloudProvider, ConnectionMode, DetectedDrive, SQL_BLOCK_ID, migrations,
};
pub use tools::CloudDriveTools;

pub const CONTRACT: &str = "cloud.drives/v1";

/// Callback invoked whenever connected cloud drives change (`topic`, `payload`).
pub type NotifyChange = Arc<dyn Fn(&str, Value) + Send + Sync>;

/// Callback to import a downloaded file into Catbot's Asset Bus.
pub type KeepDriveAsset =
    Arc<dyn Fn(&str, &str, Vec<u8>) -> Result<Uuid, String> + Send + Sync>;

#[derive(Debug, Clone, Deserialize)]
pub struct ConnectRequest {
    pub provider: String,
    pub mode: String,
    pub label: Option<String>,
    #[serde(default)]
    pub access_mode: Option<String>,
    #[serde(default)]
    pub local_path: Option<String>,
    #[serde(default)]
    pub remote_name: Option<String>,
    #[serde(default)]
    pub client_id: Option<String>,
    #[serde(default)]
    pub client_secret: Option<String>,
    #[serde(default)]
    pub tenant_id: Option<String>,
}

pub struct CloudDrives {
    store: Arc<CloudDriveStore>,
    keys: Arc<dyn KeyStorePort>,
    http: reqwest::Client,
    notify: Option<NotifyChange>,
}

impl CloudDrives {
    pub fn new(
        ledger: Arc<Mutex<SqlLedger>>,
        keys: Arc<dyn KeyStorePort>,
        http: reqwest::Client,
        notify: Option<NotifyChange>,
    ) -> Result<Self, CloudDriveError> {
        let store = Arc::new(CloudDriveStore::new(ledger)?);
        Ok(Self {
            store,
            keys,
            http,
            notify,
        })
    }

    fn emit(&self, payload: Value) {
        if let Some(cb) = &self.notify {
            cb("cloud_drives.changed", payload);
        }
    }

    fn hydrate_signed_in(&self, mut acct: CloudAccount) -> CloudAccount {
        acct.signed_in = match acct.mode {
            ConnectionMode::SyncFolder => acct
                .config
                .local_path
                .as_deref()
                .is_some_and(|p| std::path::Path::new(p).is_dir()),
            ConnectionMode::Rclone => acct
                .config
                .remote_name
                .as_deref()
                .is_some_and(|r| !r.trim().is_empty()),
            ConnectionMode::Oauth => oauth::has_tokens(self.keys.as_ref(), acct.account_id),
        };
        acct
    }

    pub fn list_accounts(&self) -> Result<Vec<CloudAccount>, CloudDriveError> {
        Ok(self
            .store
            .list()?
            .into_iter()
            .map(|a| self.hydrate_signed_in(a))
            .collect())
    }

    pub fn get_account(&self, id: Uuid) -> Result<CloudAccount, CloudDriveError> {
        Ok(self.hydrate_signed_in(self.store.get(id)?))
    }

    pub fn resolve_account_id(&self, id_or_label: &str) -> Result<Uuid, CloudDriveError> {
        let raw = id_or_label.trim();
        if let Ok(u) = Uuid::parse_str(raw) {
            return Ok(u);
        }
        let lower = raw.to_ascii_lowercase();
        let all = self.list_accounts()?;
        all.into_iter()
            .find(|a| {
                a.label.to_ascii_lowercase() == lower
                    || a.provider.as_str() == lower
                    || a.provider.display_name().to_ascii_lowercase() == lower
            })
            .map(|a| a.account_id)
            .ok_or_else(|| CloudDriveError::NotFound(raw.to_string()))
    }

    pub fn connect(&self, req: ConnectRequest) -> Result<CloudAccount, CloudDriveError> {
        let provider = CloudProvider::parse(&req.provider)?;
        let mode = ConnectionMode::parse(&req.mode)?;
        if provider == CloudProvider::ProtonDrive && mode == ConnectionMode::Oauth {
            return Err(CloudDriveError::InvalidConfig(
                "Proton Drive uses end-to-end encryption without a public OAuth API. Connect it with `rclone` or its Desktop sync folder.".into(),
            ));
        }

        match mode {
            ConnectionMode::SyncFolder => {
                let p = req
                    .local_path
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        CloudDriveError::InvalidConfig("Choose a local sync folder path.".into())
                    })?;
                if !std::path::Path::new(p).is_dir() {
                    return Err(CloudDriveError::InvalidConfig(format!(
                        "Folder does not exist on this PC: {p}"
                    )));
                }
            }
            ConnectionMode::Rclone => {
                let r = req
                    .remote_name
                    .as_deref()
                    .map(str::trim)
                    .map(|s| s.trim_end_matches(':'))
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        CloudDriveError::InvalidConfig(
                            "Enter the rclone remote name (e.g. protondrive or gdrive).".into(),
                        )
                    })?;
                if !r
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
                {
                    return Err(CloudDriveError::InvalidConfig(format!(
                        "Invalid rclone remote name: {r}"
                    )));
                }
            }
            ConnectionMode::Oauth => {
                if req
                    .client_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .is_none()
                {
                    return Err(CloudDriveError::InvalidConfig(
                        "Enter your OAuth Client ID (or choose Sync Folder / rclone mode).".into(),
                    ));
                }
            }
        }

        let id = Uuid::new_v4();
        let label = req
            .label
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| provider.display_name().to_string());
        let access_mode = req
            .access_mode
            .as_deref()
            .map(AccessMode::parse)
            .unwrap_or(AccessMode::Read);
        let now = Utc::now().to_rfc3339();

        let acct = CloudAccount {
            account_id: id,
            provider,
            label,
            mode,
            access_mode,
            config: AccountConfig {
                local_path: req.local_path.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()),
                remote_name: req
                    .remote_name
                    .map(|s| s.trim().trim_end_matches(':').to_string())
                    .filter(|s| !s.is_empty()),
                client_id: req.client_id.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()),
                account_email: None,
                tenant_id: req.tenant_id.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()),
            },
            enabled: true,
            signed_in: false,
            created_at: now.clone(),
            updated_at: now,
        };

        if let Some(sec) = req
            .client_secret
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            self.keys
                .set(&oauth::secret_key(id), sec)
                .map_err(CloudDriveError::Auth)?;
        }

        self.store.save(&acct)?;
        let hydrated = self.hydrate_signed_in(acct);
        self.emit(json!({ "connected": hydrated.account_id }));
        Ok(hydrated)
    }

    pub fn update_access(
        &self,
        id: Uuid,
        access_mode: AccessMode,
        enabled: Option<bool>,
    ) -> Result<CloudAccount, CloudDriveError> {
        let mut acct = self.store.get(id)?;
        acct.access_mode = access_mode;
        if let Some(en) = enabled {
            acct.enabled = en;
        }
        self.store.save(&acct)?;
        let hydrated = self.hydrate_signed_in(acct);
        self.emit(json!({ "updated": id }));
        Ok(hydrated)
    }

    pub fn disconnect(&self, id: Uuid) -> Result<bool, CloudDriveError> {
        oauth::clear_secrets(self.keys.as_ref(), id);
        let removed = self.store.delete(id)?;
        if removed {
            self.emit(json!({ "disconnected": id }));
        }
        Ok(removed)
    }

    /// Starts the loopback OAuth2 PKCE browser flow for a Google Drive or OneDrive account.
    pub async fn start_oauth(&self, id: Uuid) -> Result<String, CloudDriveError> {
        let acct = self.store.get(id)?;
        let store = Arc::clone(&self.store);
        let notify = self.notify.clone();
        oauth::start_pkce_flow(acct, Arc::clone(&self.keys), self.http.clone(), move |res| {
            match res {
                Ok(email) => {
                    if let Ok(mut saved) = store.get(id)
                        && let Some(em) = email
                    {
                        saved.config.account_email = Some(em);
                        let _ = store.save(&saved);
                    }
                    if let Some(cb) = &notify {
                        cb("cloud_drives.changed", json!({ "signed_in": id }));
                    }
                }
                Err(err) => {
                    if let Some(cb) = &notify {
                        cb("cloud_drives.changed", json!({ "oauth_error": err, "account_id": id }));
                    }
                }
            }
        })
        .await
    }

    pub async fn list(
        &self,
        id: Uuid,
        path: &str,
        limit: usize,
    ) -> Result<Vec<CloudEntry>, CloudDriveError> {
        let acct = self.store.get(id)?;
        backends::list_entries(&acct, path, limit, self.keys.as_ref(), &self.http).await
    }

    pub async fn search(
        &self,
        id: Uuid,
        query: &str,
        limit: usize,
    ) -> Result<Vec<CloudEntry>, CloudDriveError> {
        let acct = self.store.get(id)?;
        backends::search_entries(&acct, query, limit, self.keys.as_ref(), &self.http).await
    }

    pub async fn read_file(
        &self,
        id: Uuid,
        file: &str,
    ) -> Result<(String, String, Vec<u8>), CloudDriveError> {
        let acct = self.store.get(id)?;
        backends::read_file_bytes(&acct, file, self.keys.as_ref(), &self.http).await
    }

    pub async fn upload(
        &self,
        id: Uuid,
        folder: &str,
        filename: &str,
        bytes: Vec<u8>,
    ) -> Result<CloudEntry, CloudDriveError> {
        let acct = self.store.get(id)?;
        let entry = backends::upload_file_bytes(
            &acct,
            folder,
            filename,
            bytes,
            self.keys.as_ref(),
            &self.http,
        )
        .await?;
        self.emit(json!({ "uploaded": id, "file": entry.name }));
        Ok(entry)
    }

    pub async fn mkdir(
        &self,
        id: Uuid,
        parent: &str,
        name: &str,
    ) -> Result<CloudEntry, CloudDriveError> {
        let acct = self.store.get(id)?;
        let entry =
            backends::create_folder(&acct, parent, name, self.keys.as_ref(), &self.http).await?;
        self.emit(json!({ "mkdir": id, "folder": entry.name }));
        Ok(entry)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use keys_port::MemoryKeys;

    #[tokio::test]
    async fn sync_folder_drive_roundtrip_and_readonly_guard() {
        let tmp = std::env::temp_dir().join(format!("catbot-cd-{}", Uuid::new_v4()));
        std::fs::create_dir_all(tmp.join("Notes")).unwrap();
        std::fs::write(tmp.join("Notes/hello.md"), "# Hello Cloud").unwrap();

        let ledger = Arc::new(Mutex::new(SqlLedger::open_in_memory().unwrap()));
        let keys: Arc<dyn KeyStorePort> = Arc::new(MemoryKeys::default());
        let drives = CloudDrives::new(ledger, keys, reqwest::Client::new(), None).unwrap();

        let acct = drives
            .connect(ConnectRequest {
                provider: "proton_drive".into(),
                mode: "sync_folder".into(),
                label: Some("My Proton".into()),
                access_mode: Some("read".into()),
                local_path: Some(tmp.to_string_lossy().into_owned()),
                remote_name: None,
                client_id: None,
                client_secret: None,
                tenant_id: None,
            })
            .unwrap();
        assert!(acct.signed_in);

        let root = drives.list(acct.account_id, "", 50).await.unwrap();
        assert_eq!(root.len(), 1);
        assert!(root[0].is_folder && root[0].name == "Notes");

        let hits = drives.search(acct.account_id, "hello", 20).await.unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].path, "Notes/hello.md");

        let (name, mime, bytes) = drives
            .read_file(acct.account_id, "Notes/hello.md")
            .await
            .unwrap();
        assert_eq!(name, "hello.md");
        assert_eq!(mime, "text/markdown");
        assert_eq!(bytes, b"# Hello Cloud");

        // Read-only refuses writes & path traversal is refused.
        assert!(matches!(
            drives
                .upload(acct.account_id, "", "out.txt", b"hi".to_vec())
                .await,
            Err(CloudDriveError::ReadOnly)
        ));
        assert!(drives.read_file(acct.account_id, "../etc/passwd").await.is_err());

        // Upgrading to write allows mkdir + upload.
        drives
            .update_access(acct.account_id, AccessMode::Write, None)
            .unwrap();
        let created = drives
            .mkdir(acct.account_id, "", "Uploads")
            .await
            .unwrap();
        assert!(created.is_folder);
        let up = drives
            .upload(acct.account_id, "Uploads", "note.txt", b"saved!".to_vec())
            .await
            .unwrap();
        assert_eq!(up.name, "note.txt");
        assert_eq!(std::fs::read(tmp.join("Uploads/note.txt")).unwrap(), b"saved!");

        assert!(drives.disconnect(acct.account_id).unwrap());
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn proton_drive_refuses_oauth_with_helpful_message() {
        let ledger = Arc::new(Mutex::new(SqlLedger::open_in_memory().unwrap()));
        let keys: Arc<dyn KeyStorePort> = Arc::new(MemoryKeys::default());
        let drives = CloudDrives::new(ledger, keys, reqwest::Client::new(), None).unwrap();
        let err = drives
            .connect(ConnectRequest {
                provider: "proton_drive".into(),
                mode: "oauth".into(),
                label: None,
                access_mode: None,
                local_path: None,
                remote_name: None,
                client_id: Some("x".into()),
                client_secret: None,
                tenant_id: None,
            })
            .unwrap_err();
        assert!(err.to_string().to_lowercase().contains("rclone"));
    }
}
