//! Connected Apps Brick (`apps.mcp/v1`, `apps.pages/v1`, `apps.email/v1`).
//!
//! Owns the `apps` SQLite WAL block managed via `sql-ledger`:
//! - **MCP Server Registry (`mcp_servers`)**: stdio or HTTP/SSE MCP server registrations with
//!   env-var-only secret references (never storing raw credentials in SQLite) and live JSON-RPC
//!   2.0 `tools/list` discovery.
//! - **Published Pages (`published_pages`)**: bot-authored HTML/Markdown pages validated by strict
//!   slug rules (`^[a-z0-9][a-z0-9-]{0,63}$`) for zero-traversal local serving at `/pages/{slug}`.
//! - **Email & Webhook Accounts (`email_accounts`, `email_outbox`)**: approval-gated outbound
//!   drafts/sends via `approval-port` (`email.send`, fail-closed) with redacted secret references.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use approval_port::{ApprovalDecision, ApprovalPort, ApprovalRequest, ApprovalScope};
use chrono::{DateTime, Utc};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sql_ledger::{SqlLedger, SqlMigration};
use thiserror::Error;
use uuid::Uuid;

pub const MCP_CONTRACT: &str = "apps.mcp/v1";
pub const PAGES_CONTRACT: &str = "apps.pages/v1";
pub const EMAIL_CONTRACT: &str = "apps.email/v1";
pub const SQL_BLOCK_ID: &str = "apps";

pub fn migrations() -> Vec<SqlMigration> {
    vec![SqlMigration {
        block_id: SQL_BLOCK_ID.into(),
        revision: 1,
        description: "create mcp_servers, published_pages, email_accounts, and email_outbox tables"
            .into(),
        sql: "CREATE TABLE IF NOT EXISTS mcp_servers (
                  server_id TEXT PRIMARY KEY,
                  name TEXT NOT NULL,
                  transport TEXT NOT NULL,
                  target TEXT NOT NULL,
                  args_json TEXT NOT NULL DEFAULT '[]',
                  env_vars_json TEXT NOT NULL DEFAULT '[]',
                  enabled INTEGER NOT NULL DEFAULT 1,
                  tools_json TEXT NOT NULL DEFAULT '[]',
                  updated_at TEXT NOT NULL
              );
              CREATE TABLE IF NOT EXISTS published_pages (
                  slug TEXT PRIMARY KEY,
                  title TEXT NOT NULL,
                  bot_id TEXT NOT NULL,
                  content_type TEXT NOT NULL DEFAULT 'text/html; charset=utf-8',
                  body TEXT NOT NULL,
                  published INTEGER NOT NULL DEFAULT 1,
                  updated_at TEXT NOT NULL
              );
              CREATE TABLE IF NOT EXISTS email_accounts (
                  account_id TEXT PRIMARY KEY,
                  label TEXT NOT NULL,
                  from_address TEXT NOT NULL,
                  smtp_host TEXT NOT NULL,
                  smtp_port INTEGER NOT NULL DEFAULT 587,
                  secret_env_var TEXT NOT NULL,
                  enabled INTEGER NOT NULL DEFAULT 1,
                  updated_at TEXT NOT NULL
              );
              CREATE TABLE IF NOT EXISTS email_outbox (
                  draft_id TEXT PRIMARY KEY,
                  account_id TEXT NOT NULL REFERENCES email_accounts(account_id) ON DELETE CASCADE,
                  bot_id TEXT NOT NULL,
                  to_address TEXT NOT NULL,
                  subject TEXT NOT NULL,
                  body TEXT NOT NULL,
                  status TEXT NOT NULL,
                  created_at TEXT NOT NULL,
                  updated_at TEXT NOT NULL
              );"
            .into(),
    }]
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum McpTransport {
    Stdio,
    Http,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct McpToolInfo {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub input_schema: Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct McpServerRecord {
    pub server_id: String,
    pub name: String,
    pub transport: McpTransport,
    /// Binary path/name for `stdio`, or `http(s)://...` URL for `http`.
    pub target: String,
    #[serde(default)]
    pub args: Vec<String>,
    /// Environment variable NAMES only — never raw secret values.
    #[serde(default)]
    pub env_vars: Vec<String>,
    pub enabled: bool,
    #[serde(default)]
    pub tools: Vec<McpToolInfo>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublishedPage {
    pub slug: String,
    pub title: String,
    pub bot_id: String,
    pub content_type: String,
    pub body: String,
    pub published: bool,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EmailAccount {
    pub account_id: String,
    pub label: String,
    pub from_address: String,
    pub smtp_host: String,
    pub smtp_port: u16,
    /// Name of the environment variable holding the password/API token (never raw secrets).
    pub secret_env_var: String,
    pub enabled: bool,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EmailDraft {
    pub draft_id: Uuid,
    pub account_id: String,
    pub bot_id: String,
    pub to_address: String,
    pub subject: String,
    pub body: String,
    pub status: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Error)]
pub enum AppConnectorError {
    #[error("ledger error: {0}")]
    Ledger(#[from] sql_ledger::LedgerError),
    #[error("sqlite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("invalid slug '{0}': use lowercase letters, digits, and hyphens (1..=64 chars)")]
    InvalidSlug(String),
    #[error("invalid input: {0}")]
    InvalidInput(String),
    #[error("not found: {0}")]
    NotFound(String),
    #[error("action denied by approval gate: {0}")]
    Denied(String),
    #[error("http error: {0}")]
    Http(String),
}

/// Validates a Published Page slug strictly to prevent any path traversal or XSS path injection.
pub fn validate_page_slug(slug: &str) -> Result<(), AppConnectorError> {
    if slug.is_empty() || slug.len() > 64 {
        return Err(AppConnectorError::InvalidSlug(slug.to_string()));
    }
    let bytes = slug.as_bytes();
    if !bytes[0].is_ascii_lowercase() && !bytes[0].is_ascii_digit() {
        return Err(AppConnectorError::InvalidSlug(slug.to_string()));
    }
    if !bytes
        .iter()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
    {
        return Err(AppConnectorError::InvalidSlug(slug.to_string()));
    }
    Ok(())
}

/// Persistent SQLite coordinator for MCP servers, Published Pages, and approval-gated Email.
pub struct SqliteAppConnectors {
    ledger: Arc<Mutex<SqlLedger>>,
    approval: Arc<dyn ApprovalPort>,
    pages_dir: PathBuf,
    http: reqwest::Client,
}

impl SqliteAppConnectors {
    pub fn new(
        ledger: Arc<Mutex<SqlLedger>>,
        approval: Arc<dyn ApprovalPort>,
        pages_dir: PathBuf,
    ) -> Result<Self, AppConnectorError> {
        ledger.lock().unwrap().apply_migrations(&migrations())?;
        let _ = std::fs::create_dir_all(&pages_dir);
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(5))
            .build()
            .map_err(|e| AppConnectorError::Http(e.to_string()))?;
        Ok(Self {
            ledger,
            approval,
            pages_dir,
            http,
        })
    }

    // -----------------------------------------------------------------------
    // MCP Server Registry
    // -----------------------------------------------------------------------

    pub fn upsert_mcp_server(
        &self,
        server_id: String,
        name: String,
        transport: McpTransport,
        target: String,
        args: Vec<String>,
        env_vars: Vec<String>,
    ) -> Result<McpServerRecord, AppConnectorError> {
        let sid = server_id.trim().to_string();
        if sid.is_empty() || target.trim().is_empty() {
            return Err(AppConnectorError::InvalidInput(
                "server_id and target are required".into(),
            ));
        }
        if transport == McpTransport::Http
            && !(target.starts_with("http://") || target.starts_with("https://"))
        {
            return Err(AppConnectorError::InvalidInput(
                "HTTP MCP target must start with http:// or https://".into(),
            ));
        }
        if env_vars.iter().any(|v| v.contains('=')) {
            return Err(AppConnectorError::InvalidInput(
                "env_vars must list variable NAMES only (never KEY=VALUE secrets)".into(),
            ));
        }
        let now = Utc::now();
        let rec = McpServerRecord {
            server_id: sid.clone(),
            name: if name.trim().is_empty() { sid.clone() } else { name.trim().to_string() },
            transport,
            target: target.trim().to_string(),
            args,
            env_vars,
            enabled: true,
            tools: vec![],
            updated_at: now,
        };
        let guard = self.ledger.lock().unwrap();
        guard.connection().execute(
            "INSERT OR REPLACE INTO mcp_servers
             (server_id, name, transport, target, args_json, env_vars_json, enabled, tools_json, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, 1, '[]', ?7)",
            params![
                rec.server_id,
                rec.name,
                transport_to_str(rec.transport),
                rec.target,
                serde_json::to_string(&rec.args).unwrap_or_else(|_| "[]".into()),
                serde_json::to_string(&rec.env_vars).unwrap_or_else(|_| "[]".into()),
                now.to_rfc3339()
            ],
        )?;
        Ok(rec)
    }

    pub fn list_mcp_servers(&self) -> Result<Vec<McpServerRecord>, AppConnectorError> {
        let guard = self.ledger.lock().unwrap();
        let mut stmt = guard.connection().prepare(
            "SELECT server_id, name, transport, target, args_json, env_vars_json, enabled, tools_json, updated_at
             FROM mcp_servers ORDER BY name COLLATE NOCASE ASC",
        )?;
        let rows = stmt.query_map([], |r| {
            let args_s: String = r.get(4)?;
            let env_s: String = r.get(5)?;
            let tools_s: String = r.get(7)?;
            Ok(McpServerRecord {
                server_id: r.get(0)?,
                name: r.get(1)?,
                transport: str_to_transport(&r.get::<_, String>(2)?),
                target: r.get(3)?,
                args: serde_json::from_str(&args_s).unwrap_or_default(),
                env_vars: serde_json::from_str(&env_s).unwrap_or_default(),
                enabled: r.get::<_, i64>(6)? != 0,
                tools: serde_json::from_str(&tools_s).unwrap_or_default(),
                updated_at: parse_dt(&r.get::<_, String>(8)?),
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    /// Probes an HTTP JSON-RPC 2.0 MCP server via `tools/list` and caches discovered tool metadata.
    pub async fn probe_http_mcp_tools(
        &self,
        server_id: &str,
    ) -> Result<Vec<McpToolInfo>, AppConnectorError> {
        let srv = self
            .list_mcp_servers()?
            .into_iter()
            .find(|s| s.server_id == server_id)
            .ok_or_else(|| AppConnectorError::NotFound(server_id.to_string()))?;
        if srv.transport != McpTransport::Http {
            return Err(AppConnectorError::InvalidInput(
                "probe_http_mcp_tools requires an HTTP MCP server".into(),
            ));
        }

        let resp = self
            .http
            .post(&srv.target)
            .timeout(Duration::from_secs(10))
            .json(&json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "tools/list",
                "params": {}
            }))
            .send()
            .await
            .map_err(|e| AppConnectorError::Http(e.to_string()))?;
        if !resp.status().is_success() {
            return Err(AppConnectorError::Http(format!("HTTP {}", resp.status())));
        }
        let body: Value = resp
            .json()
            .await
            .map_err(|e| AppConnectorError::Http(e.to_string()))?;
        let tools_val = body["result"]["tools"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        let tools: Vec<McpToolInfo> = tools_val
            .into_iter()
            .filter_map(|v| {
                Some(McpToolInfo {
                    name: v["name"].as_str()?.to_string(),
                    description: v["description"].as_str().unwrap_or_default().to_string(),
                    input_schema: v
                        .get("inputSchema")
                        .or_else(|| v.get("input_schema"))
                        .cloned()
                        .unwrap_or_else(|| json!({})),
                })
            })
            .collect();

        let guard = self.ledger.lock().unwrap();
        guard.connection().execute(
            "UPDATE mcp_servers SET tools_json = ?1, updated_at = ?2 WHERE server_id = ?3",
            params![
                serde_json::to_string(&tools).unwrap_or_else(|_| "[]".into()),
                Utc::now().to_rfc3339(),
                server_id
            ],
        )?;
        Ok(tools)
    }

    // -----------------------------------------------------------------------
    // Published Pages
    // -----------------------------------------------------------------------

    pub fn publish_page(
        &self,
        slug: String,
        title: String,
        bot_id: String,
        body: String,
    ) -> Result<PublishedPage, AppConnectorError> {
        validate_page_slug(&slug)?;
        let now = Utc::now();
        let page = PublishedPage {
            slug: slug.clone(),
            title: if title.trim().is_empty() { slug.clone() } else { title.trim().to_string() },
            bot_id,
            content_type: "text/html; charset=utf-8".into(),
            body,
            published: true,
            updated_at: now,
        };
        {
            let guard = self.ledger.lock().unwrap();
            guard.connection().execute(
                "INSERT OR REPLACE INTO published_pages
                 (slug, title, bot_id, content_type, body, published, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, 1, ?6)",
                params![
                    page.slug,
                    page.title,
                    page.bot_id,
                    page.content_type,
                    page.body,
                    now.to_rfc3339()
                ],
            )?;
        }
        // Mirror a static HTML snapshot on disk inside `pages_dir/<slug>.html` for offline inspection.
        let _ = std::fs::write(self.pages_dir.join(format!("{}.html", page.slug)), &page.body);
        Ok(page)
    }

    pub fn get_published_page(&self, slug: &str) -> Result<PublishedPage, AppConnectorError> {
        validate_page_slug(slug)?;
        let guard = self.ledger.lock().unwrap();
        guard
            .connection()
            .query_row(
                "SELECT slug, title, bot_id, content_type, body, published, updated_at
                 FROM published_pages WHERE slug = ?1 AND published = 1",
                params![slug],
                |r| {
                    Ok(PublishedPage {
                        slug: r.get(0)?,
                        title: r.get(1)?,
                        bot_id: r.get(2)?,
                        content_type: r.get(3)?,
                        body: r.get(4)?,
                        published: r.get::<_, i64>(5)? != 0,
                        updated_at: parse_dt(&r.get::<_, String>(6)?),
                    })
                },
            )
            .optional()?
            .ok_or_else(|| AppConnectorError::NotFound(slug.to_string()))
    }

    pub fn list_published_pages(&self) -> Result<Vec<PublishedPage>, AppConnectorError> {
        let guard = self.ledger.lock().unwrap();
        let mut stmt = guard.connection().prepare(
            "SELECT slug, title, bot_id, content_type, body, published, updated_at
             FROM published_pages WHERE published = 1 ORDER BY updated_at DESC",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(PublishedPage {
                slug: r.get(0)?,
                title: r.get(1)?,
                bot_id: r.get(2)?,
                content_type: r.get(3)?,
                body: r.get(4)?,
                published: r.get::<_, i64>(5)? != 0,
                updated_at: parse_dt(&r.get::<_, String>(6)?),
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    // -----------------------------------------------------------------------
    // Approval-Gated Email Bridge
    // -----------------------------------------------------------------------

    pub fn upsert_email_account(
        &self,
        account_id: String,
        label: String,
        from_address: String,
        smtp_host: String,
        smtp_port: u16,
        secret_env_var: String,
    ) -> Result<EmailAccount, AppConnectorError> {
        if account_id.trim().is_empty()
            || !from_address.contains('@')
            || smtp_host.trim().is_empty()
            || secret_env_var.trim().is_empty()
            || secret_env_var.contains('=')
        {
            return Err(AppConnectorError::InvalidInput(
                "valid account_id, from_address, smtp_host, and env-var-only secret_env_var are required"
                    .into(),
            ));
        }
        let now = Utc::now();
        let acct = EmailAccount {
            account_id: account_id.trim().to_string(),
            label: if label.trim().is_empty() { account_id.trim().to_string() } else { label.trim().to_string() },
            from_address: from_address.trim().to_string(),
            smtp_host: smtp_host.trim().to_string(),
            smtp_port,
            secret_env_var: secret_env_var.trim().to_string(),
            enabled: true,
            updated_at: now,
        };
        let guard = self.ledger.lock().unwrap();
        guard.connection().execute(
            "INSERT OR REPLACE INTO email_accounts
             (account_id, label, from_address, smtp_host, smtp_port, secret_env_var, enabled, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, 1, ?7)",
            params![
                acct.account_id,
                acct.label,
                acct.from_address,
                acct.smtp_host,
                i64::from(acct.smtp_port),
                acct.secret_env_var,
                now.to_rfc3339()
            ],
        )?;
        Ok(acct)
    }

    pub fn list_email_accounts(&self) -> Result<Vec<EmailAccount>, AppConnectorError> {
        let guard = self.ledger.lock().unwrap();
        let mut stmt = guard.connection().prepare(
            "SELECT account_id, label, from_address, smtp_host, smtp_port, secret_env_var, enabled, updated_at
             FROM email_accounts ORDER BY label COLLATE NOCASE ASC",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(EmailAccount {
                account_id: r.get(0)?,
                label: r.get(1)?,
                from_address: r.get(2)?,
                smtp_host: r.get(3)?,
                smtp_port: r.get::<_, i64>(4)?.clamp(1, 65535) as u16,
                secret_env_var: r.get(5)?,
                enabled: r.get::<_, i64>(6)? != 0,
                updated_at: parse_dt(&r.get::<_, String>(7)?),
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    /// Creates an outbound email draft; always safe (no network send until approved).
    pub fn create_email_draft(
        &self,
        account_id: String,
        bot_id: String,
        to_address: String,
        subject: String,
        body: String,
    ) -> Result<EmailDraft, AppConnectorError> {
        if !to_address.contains('@') || subject.trim().is_empty() {
            return Err(AppConnectorError::InvalidInput(
                "valid to_address and non-empty subject are required".into(),
            ));
        }
        let now = Utc::now();
        let draft = EmailDraft {
            draft_id: Uuid::new_v4(),
            account_id,
            bot_id,
            to_address: to_address.trim().to_string(),
            subject: subject.trim().to_string(),
            body,
            status: "draft".into(),
            created_at: now,
            updated_at: now,
        };
        let guard = self.ledger.lock().unwrap();
        guard.connection().execute(
            "INSERT INTO email_outbox
             (draft_id, account_id, bot_id, to_address, subject, body, status, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'draft', ?7, ?8)",
            params![
                draft.draft_id.to_string(),
                draft.account_id,
                draft.bot_id,
                draft.to_address,
                draft.subject,
                draft.body,
                now.to_rfc3339(),
                now.to_rfc3339()
            ],
        )?;
        Ok(draft)
    }

    /// Approves and marks an outbound email draft ready for delivery strictly via `approval-port`.
    pub fn approve_and_queue_send(&self, draft_id: Uuid) -> Result<EmailDraft, AppConnectorError> {
        let mut draft = self.get_draft(draft_id)?;
        let req = ApprovalRequest {
            request_id: Uuid::new_v4(),
            bot_id: draft.bot_id.clone(),
            action_kind: "email.send".into(),
            summary: format!("Send email '{}' to {}", draft.subject, draft.to_address),
            detail: format!("account={}", draft.account_id),
            proposed_scope: ApprovalScope::Once,
        };
        match self.approval.decide(&req) {
            Ok(ApprovalDecision::Allow(_)) => {
                let now = Utc::now();
                draft.status = "approved_queued".into();
                draft.updated_at = now;
                let guard = self.ledger.lock().unwrap();
                guard.connection().execute(
                    "UPDATE email_outbox SET status = 'approved_queued', updated_at = ?1 WHERE draft_id = ?2",
                    params![now.to_rfc3339(), draft_id.to_string()],
                )?;
                Ok(draft)
            }
            Ok(ApprovalDecision::Deny { reason }) => Err(AppConnectorError::Denied(
                reason.unwrap_or_else(|| "email.send approval required".into()),
            )),
            Err(e) => Err(AppConnectorError::Denied(e.to_string())),
        }
    }

    pub fn list_email_drafts(&self) -> Result<Vec<EmailDraft>, AppConnectorError> {
        let guard = self.ledger.lock().unwrap();
        let mut stmt = guard.connection().prepare(
            "SELECT draft_id, account_id, bot_id, to_address, subject, body, status, created_at, updated_at
             FROM email_outbox ORDER BY created_at DESC LIMIT 100",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, String>(5)?,
                r.get::<_, String>(6)?,
                r.get::<_, String>(7)?,
                r.get::<_, String>(8)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (id_s, acct, bot, to, subj, body, status, c_at, u_at) = row?;
            if let Ok(draft_id) = Uuid::parse_str(&id_s) {
                out.push(EmailDraft {
                    draft_id,
                    account_id: acct,
                    bot_id: bot,
                    to_address: to,
                    subject: subj,
                    body,
                    status,
                    created_at: parse_dt(&c_at),
                    updated_at: parse_dt(&u_at),
                });
            }
        }
        Ok(out)
    }

    fn get_draft(&self, draft_id: Uuid) -> Result<EmailDraft, AppConnectorError> {
        self.list_email_drafts()?
            .into_iter()
            .find(|d| d.draft_id == draft_id)
            .ok_or_else(|| AppConnectorError::NotFound(draft_id.to_string()))
    }
}

fn transport_to_str(t: McpTransport) -> &'static str {
    match t {
        McpTransport::Stdio => "stdio",
        McpTransport::Http => "http",
    }
}

fn str_to_transport(s: &str) -> McpTransport {
    match s {
        "http" => McpTransport::Http,
        _ => McpTransport::Stdio,
    }
}

fn parse_dt(s: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(s)
        .map(|d| d.with_timezone(&Utc))
        .unwrap_or_else(|_| Utc::now())
}

#[cfg(test)]
mod tests {
    use super::*;
    use approval_port::ApprovalError;
    use axum::{Json, Router, routing::post};
    use std::sync::atomic::{AtomicBool, Ordering};

    struct ToggleApproval(AtomicBool);
    impl ApprovalPort for ToggleApproval {
        fn decide(&self, req: &ApprovalRequest) -> Result<ApprovalDecision, ApprovalError> {
            if self.0.load(Ordering::SeqCst) {
                Ok(ApprovalDecision::Allow(req.proposed_scope.clone()))
            } else {
                Ok(ApprovalDecision::Deny {
                    reason: Some("approval required".into()),
                })
            }
        }
    }

    #[tokio::test]
    async fn probes_http_mcp_publishes_safe_pages_and_gates_email_sends() {
        let app = Router::new().route(
            "/mcp",
            post(|| async {
                Json(json!({
                    "jsonrpc": "2.0",
                    "id": 1,
                    "result": {
                        "tools": [{
                            "name": "codex.lookup",
                            "description": "Search local codex",
                            "inputSchema": { "type": "object" }
                        }]
                    }
                }))
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let tmp = tempfile::tempdir().unwrap();
        let ledger = Arc::new(Mutex::new(SqlLedger::open_in_memory().unwrap()));
        let gate = Arc::new(ToggleApproval(AtomicBool::new(false)));
        let connectors = SqliteAppConnectors::new(
            ledger,
            gate.clone(),
            tmp.path().join("pages"),
        )
        .unwrap();

        // Reject raw secret KEY=VALUE in env_vars.
        assert!(matches!(
            connectors.upsert_mcp_server(
                "bad".into(),
                "Bad".into(),
                McpTransport::Stdio,
                "mcp-bin".into(),
                vec![],
                vec!["API_KEY=secret123".into()],
            ),
            Err(AppConnectorError::InvalidInput(_))
        ));

        // Register & probe HTTP MCP server.
        connectors
            .upsert_mcp_server(
                "local-mcp".into(),
                "Local MCP".into(),
                McpTransport::Http,
                format!("http://{addr}/mcp"),
                vec![],
                vec!["MCP_TOKEN".into()],
            )
            .unwrap();
        let tools = connectors.probe_http_mcp_tools("local-mcp").await.unwrap();
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0].name, "codex.lookup");

        // Published Pages block traversal slugs and serve valid ones.
        assert!(matches!(
            connectors.publish_page("../escape".into(), "Bad".into(), "bot".into(), "<p>x</p>".into()),
            Err(AppConnectorError::InvalidSlug(_))
        ));
        let page = connectors
            .publish_page(
                "hello-world".into(),
                "Hello World".into(),
                "codemonkey".into(),
                "<h1>Hello Moo</h1>".into(),
            )
            .unwrap();
        assert_eq!(connectors.get_published_page(&page.slug).unwrap().title, "Hello World");

        // Email drafts fail closed until approved.
        connectors
            .upsert_email_account(
                "work".into(),
                "Work Mail".into(),
                "moo@example.com".into(),
                "smtp.example.com".into(),
                587,
                "CATBOT_SMTP_PASS".into(),
            )
            .unwrap();
        let draft = connectors
            .create_email_draft(
                "work".into(),
                "postie".into(),
                "team@example.com".into(),
                "Status".into(),
                "All bricks green.".into(),
            )
            .unwrap();
        assert!(matches!(
            connectors.approve_and_queue_send(draft.draft_id),
            Err(AppConnectorError::Denied(_))
        ));
        gate.0.store(true, Ordering::SeqCst);
        let queued = connectors.approve_and_queue_send(draft.draft_id).unwrap();
        assert_eq!(queued.status, "approved_queued");
    }
}
