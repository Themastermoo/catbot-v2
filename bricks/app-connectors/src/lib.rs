//! Published pages (`apps.pages/v1`): pages a bot wrote, served at `/pages/{slug}`.
//!
//! A page is somebody else's code in the person's browser, so it is served shut in: see
//! [`PAGE_HEADERS`]. Publishing and taking down ask the person first ([`PageTools`]).
//!
//! This brick once kept the connected apps and mailboxes too. `mcp-client` and `email-box` own
//! those tables now; its first revision still makes them, because an applied one never changes.

mod tools;

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use chrono::{DateTime, Utc};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use sql_ledger::{SqlLedger, SqlMigration};
use thiserror::Error;

pub use tools::PageTools;

pub const PAGES_CONTRACT: &str = "apps.pages/v1";
pub const SQL_BLOCK_ID: &str = "apps";

/// The most a page may hold.
const MOST_BODY: usize = 5 * 1024 * 1024;

/// How every page is served, at both doors. The sandbox gives it an origin of its own, so it can't
/// read what Catbot keeps in the browser (a paired device's key among it). Its scripts run, but
/// nothing on it may load from or talk to any address, Catbot's own included.
pub const PAGE_HEADERS: [(&str, &str); 7] = [
    ("content-type", "text/html; charset=utf-8"),
    (
        "content-security-policy",
        "sandbox allow-scripts; default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src data: blob:; \
         font-src data:; media-src data: blob:; connect-src 'none'; form-action 'none'; base-uri 'none'; frame-ancestors 'self'",
    ),
    ("referrer-policy", "no-referrer"),
    ("cross-origin-opener-policy", "same-origin"),
    ("cross-origin-resource-policy", "same-origin"),
    ("x-content-type-options", "nosniff"),
    // A page that was taken down is gone, not kept by the browser.
    ("cache-control", "no-store"),
];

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

#[derive(Debug, Error)]
pub enum AppConnectorError {
    #[error("ledger error: {0}")]
    Ledger(#[from] sql_ledger::LedgerError),
    #[error("sqlite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("invalid slug '{0}': use lowercase letters, digits, and hyphens (1..=64 chars)")]
    InvalidSlug(String),
    #[error("{0}")]
    InvalidInput(String),
    #[error("there's no page '{0}'")]
    NotFound(String),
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

/// The pages, in SQLite, with a copy of each on disk to look at.
pub struct SqliteAppConnectors {
    ledger: Arc<Mutex<SqlLedger>>,
    pages_dir: PathBuf,
}

impl SqliteAppConnectors {
    pub fn new(ledger: Arc<Mutex<SqlLedger>>, pages_dir: PathBuf) -> Result<Self, AppConnectorError> {
        ledger.lock().unwrap().apply_migrations(&migrations())?;
        let _ = std::fs::create_dir_all(&pages_dir);
        Ok(Self { ledger, pages_dir })
    }

    /// Publishes a page, or puts a new version in the place of the one with this slug.
    pub fn publish_page(&self, slug: String, title: String, bot_id: String, body: String) -> Result<PublishedPage, AppConnectorError> {
        validate_page_slug(&slug)?;
        if body.len() > MOST_BODY {
            return Err(AppConnectorError::InvalidInput("the page is too big: 5 MB at most".into()));
        }
        let now = Utc::now();
        let page = PublishedPage {
            title: if title.trim().is_empty() { slug.clone() } else { title.trim().to_string() },
            slug,
            bot_id,
            content_type: "text/html; charset=utf-8".into(),
            body,
            published: true,
            updated_at: now,
        };
        self.ledger.lock().unwrap().connection().execute(
            "INSERT OR REPLACE INTO published_pages (slug, title, bot_id, content_type, body, published, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, 1, ?6)",
            params![page.slug, page.title, page.bot_id, page.content_type, page.body, now.to_rfc3339()],
        )?;
        let _ = std::fs::write(self.pages_dir.join(format!("{}.html", page.slug)), &page.body);
        Ok(page)
    }

    /// Takes a page down at both doors. Its words stay in the database, unpublished.
    pub fn take_down_page(&self, slug: &str) -> Result<(), AppConnectorError> {
        validate_page_slug(slug)?;
        let taken = self.ledger.lock().unwrap().connection().execute(
            "UPDATE published_pages SET published = 0, updated_at = ?2 WHERE slug = ?1 AND published = 1",
            params![slug, Utc::now().to_rfc3339()],
        )?;
        if taken == 0 {
            return Err(AppConnectorError::NotFound(slug.to_string()));
        }
        let _ = std::fs::remove_file(self.pages_dir.join(format!("{slug}.html")));
        Ok(())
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
}

fn parse_dt(s: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(s).map(|d| d.with_timezone(&Utc)).unwrap_or_else(|_| Utc::now())
}
