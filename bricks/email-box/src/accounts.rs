//! The mailboxes: their servers, the bots chosen for each, and where the password is.

use std::sync::{Arc, Mutex};

use chrono::{DateTime, Utc};
use keys_port::{KeyStorePort, is_masked};
use rusqlite::{Row, params};
use serde::{Deserialize, Serialize};
use sql_ledger::{SqlLedger, SqlMigration};

pub const SQL_BLOCK_ID: &str = "email";

pub fn migrations() -> Vec<SqlMigration> {
    vec![
        SqlMigration {
            block_id: SQL_BLOCK_ID.into(),
            revision: 1,
            description: "take over email_accounts and email_outbox from app-connectors, as it made them".into(),
            // The same tables app-connectors' first revision makes, so either may run first.
            sql: "CREATE TABLE IF NOT EXISTS email_accounts (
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
        },
        SqlMigration {
            block_id: SQL_BLOCK_ID.into(),
            revision: 2,
            description: "incoming server, chosen bots, replies, and how a send went".into(),
            // Nothing ever sent an 'approved_queued' draft, so it is a draft again, never sent by itself.
            sql: "ALTER TABLE email_accounts ADD COLUMN username TEXT NOT NULL DEFAULT '';
                  ALTER TABLE email_accounts ADD COLUMN smtp_security TEXT NOT NULL DEFAULT '';
                  ALTER TABLE email_accounts ADD COLUMN imap_host TEXT NOT NULL DEFAULT '';
                  ALTER TABLE email_accounts ADD COLUMN imap_port INTEGER NOT NULL DEFAULT 993;
                  ALTER TABLE email_accounts ADD COLUMN imap_security TEXT NOT NULL DEFAULT 'tls';
                  ALTER TABLE email_accounts ADD COLUMN bots_json TEXT NOT NULL DEFAULT '[]';
                  ALTER TABLE email_outbox ADD COLUMN cc_address TEXT NOT NULL DEFAULT '';
                  ALTER TABLE email_outbox ADD COLUMN in_reply_to TEXT NOT NULL DEFAULT '';
                  ALTER TABLE email_outbox ADD COLUMN reply_refs TEXT NOT NULL DEFAULT '';
                  ALTER TABLE email_outbox ADD COLUMN problem TEXT;
                  UPDATE email_outbox SET status = 'draft' WHERE status = 'approved_queued';"
                .into(),
        },
    ]
}

/// How a mail server speaks: TLS from the first byte, upgraded with STARTTLS, or (on this
/// computer only) plain.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Security {
    #[default]
    Tls,
    Starttls,
    Plain,
}

impl Security {
    fn word(self) -> &'static str {
        match self {
            Self::Tls => "tls",
            Self::Starttls => "starttls",
            Self::Plain => "plain",
        }
    }

    /// Rows from before this was kept have no word; the port tells.
    fn read(word: &str, port: u16) -> Self {
        match word {
            "tls" => Self::Tls,
            "starttls" => Self::Starttls,
            "plain" => Self::Plain,
            _ if matches!(port, 465 | 993) => Self::Tls,
            _ => Self::Starttls,
        }
    }
}

/// A mailbox as a page sees it. It says whether there is a password, never what it is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Account {
    pub account_id: String,
    pub label: String,
    pub from_address: String,
    /// The sign-in name, when it isn't the address.
    pub username: String,
    pub smtp_host: String,
    pub smtp_port: u16,
    pub smtp_security: Security,
    pub imap_host: String,
    pub imap_port: u16,
    pub imap_security: Security,
    /// An older way to give the password: a variable set for Catbot itself.
    pub secret_env_var: String,
    pub has_password: bool,
    pub enabled: bool,
    pub bot_ids: Vec<String>,
    pub updated_at: DateTime<Utc>,
}

/// A mailbox with its password, for this brick only.
#[derive(Clone)]
pub(crate) struct Mailbox {
    pub address: String,
    pub login: String,
    pub password: String,
    pub imap_host: String,
    pub imap_port: u16,
    pub imap_security: Security,
    pub smtp_host: String,
    pub smtp_port: u16,
    pub smtp_security: Security,
}

/// What to change; what is left out stays as it is.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct AccountChange {
    pub label: Option<String>,
    pub from_address: Option<String>,
    pub username: Option<String>,
    pub password: Option<String>,
    pub smtp_host: Option<String>,
    pub smtp_port: Option<u16>,
    pub smtp_security: Option<Security>,
    pub imap_host: Option<String>,
    pub imap_port: Option<u16>,
    pub imap_security: Option<Security>,
    pub secret_env_var: Option<String>,
    pub enabled: Option<bool>,
    pub bot_ids: Option<Vec<String>>,
}

/// The servers for a well-known address, filled in for the person.
pub fn guess(address: &str) -> Option<(&'static str, u16, Security, &'static str, u16, Security)> {
    let domain = address.rsplit('@').next()?.to_lowercase();
    Some(match domain.as_str() {
        "gmail.com" | "googlemail.com" => ("imap.gmail.com", 993, Security::Tls, "smtp.gmail.com", 465, Security::Tls),
        "outlook.com" | "hotmail.com" | "live.com" | "msn.com" => ("outlook.office365.com", 993, Security::Tls, "smtp.office365.com", 587, Security::Starttls),
        "yahoo.com" | "ymail.com" => ("imap.mail.yahoo.com", 993, Security::Tls, "smtp.mail.yahoo.com", 465, Security::Tls),
        "icloud.com" | "me.com" | "mac.com" => ("imap.mail.me.com", 993, Security::Tls, "smtp.mail.me.com", 587, Security::Starttls),
        "aol.com" => ("imap.aol.com", 993, Security::Tls, "smtp.aol.com", 465, Security::Tls),
        "fastmail.com" | "fastmail.fm" => ("imap.fastmail.com", 993, Security::Tls, "smtp.fastmail.com", 465, Security::Tls),
        "zoho.com" => ("imap.zoho.com", 993, Security::Tls, "smtp.zoho.com", 465, Security::Tls),
        "gmx.com" | "gmx.net" => ("imap.gmx.com", 993, Security::Tls, "mail.gmx.com", 465, Security::Tls),
        _ => return None,
    })
}

pub(crate) struct Accounts {
    pub ledger: Arc<Mutex<SqlLedger>>,
    pub keys: Arc<dyn KeyStorePort>,
}

/// An account worked out but not yet saved, with its password.
pub(crate) struct Planned {
    pub account: Account,
    pub password: Option<String>,
}

fn from_row(r: &Row) -> rusqlite::Result<Account> {
    let smtp_port = r.get::<_, i64>(5)?.clamp(1, 65535) as u16;
    let imap_port = r.get::<_, i64>(8)?.clamp(1, 65535) as u16;
    Ok(Account {
        account_id: r.get(0)?,
        label: r.get(1)?,
        from_address: r.get(2)?,
        username: r.get(3)?,
        smtp_host: r.get(4)?,
        smtp_port,
        smtp_security: Security::read(&r.get::<_, String>(6)?, smtp_port),
        imap_host: r.get(7)?,
        imap_port,
        imap_security: Security::read(&r.get::<_, String>(9)?, imap_port),
        secret_env_var: r.get(10)?,
        has_password: false,
        enabled: r.get::<_, i64>(11)? != 0,
        bot_ids: serde_json::from_str(&r.get::<_, String>(12)?).unwrap_or_default(),
        updated_at: DateTime::parse_from_rfc3339(&r.get::<_, String>(13)?).map(|d| d.with_timezone(&Utc)).unwrap_or_default(),
    })
}

impl Accounts {
    fn key(id: &str) -> String {
        format!("email/{id}/password")
    }

    fn password(&self, a: &Account) -> Result<Option<String>, String> {
        Ok(self.keys.get(&Self::key(&a.account_id))?.or_else(|| std::env::var(&a.secret_env_var).ok()).filter(|p| !p.is_empty()))
    }

    pub fn list(&self) -> Result<Vec<Account>, String> {
        let mut all = {
            let guard = self.ledger.lock().unwrap();
            let work = || {
                let mut stmt = guard.connection().prepare(
                    "SELECT account_id, label, from_address, username, smtp_host, smtp_port, smtp_security, imap_host, imap_port,
                            imap_security, secret_env_var, enabled, bots_json, updated_at
                     FROM email_accounts ORDER BY label COLLATE NOCASE, account_id",
                )?;
                stmt.query_map([], from_row)?.collect::<rusqlite::Result<Vec<_>>>()
            };
            work().map_err(|e| format!("couldn't read the mailboxes: {e}"))?
        };
        for a in &mut all {
            a.has_password = self.password(a)?.is_some();
        }
        Ok(all)
    }

    pub fn get(&self, id: &str) -> Result<Account, String> {
        self.list()?.into_iter().find(|a| a.account_id == id).ok_or_else(|| "there's no such mailbox".into())
    }

    pub fn mailbox(&self, a: &Account) -> Result<Mailbox, String> {
        let password = self.password(a)?.ok_or("this mailbox has no password saved: enter it in Settings, Email")?;
        Ok(Self::with_password(a, password))
    }

    pub fn with_password(a: &Account, password: String) -> Mailbox {
        Mailbox {
            address: a.from_address.clone(),
            login: if a.username.is_empty() { a.from_address.clone() } else { a.username.clone() },
            password,
            imap_host: a.imap_host.clone(),
            imap_port: a.imap_port,
            imap_security: a.imap_security,
            smtp_host: a.smtp_host.clone(),
            smtp_port: a.smtp_port,
            smtp_security: a.smtp_security,
        }
    }

    /// The account a change makes, checked, with well-known servers filled in.
    pub fn plan(&self, id: &str, change: AccountChange) -> Result<Planned, String> {
        if id.is_empty() || id.len() > 64 || !id.chars().all(|c| c.is_ascii_alphanumeric() || "-_.@".contains(c)) {
            return Err("a mailbox's id has letters, digits and - _ . @ only".into());
        }
        let before = self.list()?.into_iter().find(|a| a.account_id == id);
        let trimmed = |given: Option<String>, was: Option<&String>| given.map(|v| v.trim().to_string()).or(was.cloned()).unwrap_or_default();
        let b = before.as_ref();
        let from_address = trimmed(change.from_address, b.map(|a| &a.from_address));
        if from_address.parse::<lettre::Address>().is_err() {
            return Err("an email address, please".into());
        }
        // Another address starts from its own servers, not the old one's.
        let same = b.filter(|a| a.from_address == from_address);
        let known = guess(&from_address);
        let mut imap_host = trimmed(change.imap_host, same.map(|a| &a.imap_host));
        let mut imap_port = change.imap_port.or(same.map(|a| a.imap_port));
        let mut imap_security = change.imap_security.or(same.map(|a| a.imap_security));
        let mut smtp_host = trimmed(change.smtp_host, same.map(|a| &a.smtp_host));
        let mut smtp_port = change.smtp_port.or(same.map(|a| a.smtp_port));
        let mut smtp_security = change.smtp_security.or(same.map(|a| a.smtp_security));
        if let Some((ih, ip, is, sh, sp, ss)) = known {
            if imap_host.is_empty() {
                (imap_host, imap_port, imap_security) = (ih.into(), Some(ip), Some(is));
            }
            if smtp_host.is_empty() {
                (smtp_host, smtp_port, smtp_security) = (sh.into(), Some(sp), Some(ss));
            }
        }
        if smtp_host.is_empty() {
            return Err("Catbot doesn't know this address's mail servers: fill them in".into());
        }
        let imap_security = imap_security.unwrap_or_else(|| Security::read("", imap_port.unwrap_or(993)));
        let smtp_security = smtp_security.unwrap_or_else(|| Security::read("", smtp_port.unwrap_or(587)));
        for (host, security) in [(&imap_host, imap_security), (&smtp_host, smtp_security)] {
            if host.chars().any(|c| c.is_whitespace() || c.is_control() || c == '/') {
                return Err(format!("{host:?} isn't a server name"));
            }
            if security == Security::Plain && !crate::wire::is_loopback(host) {
                return Err("Catbot only reaches a mail server without TLS on this computer itself".into());
            }
        }
        let secret_env_var = trimmed(change.secret_env_var, b.map(|a| &a.secret_env_var));
        if secret_env_var.contains('=') {
            return Err("give the variable's name only, not its value".into());
        }
        let label = trimmed(change.label, b.map(|a| &a.label));
        let mut account = Account {
            account_id: id.into(),
            label: if label.is_empty() { from_address.clone() } else { label },
            username: trimmed(change.username, same.map(|a| &a.username)),
            from_address,
            smtp_host,
            smtp_port: smtp_port.filter(|p| *p > 0).unwrap_or(if smtp_security == Security::Tls { 465 } else { 587 }),
            smtp_security,
            imap_host,
            imap_port: imap_port.filter(|p| *p > 0).unwrap_or(if imap_security == Security::Tls { 993 } else { 143 }),
            imap_security,
            secret_env_var,
            has_password: false,
            enabled: change.enabled.or(b.map(|a| a.enabled)).unwrap_or(true),
            bot_ids: change.bot_ids.or(b.map(|a| a.bot_ids.clone())).unwrap_or_default(),
            updated_at: Utc::now(),
        };
        // The saved password only ever goes where it went before: a mailbox pointed at another
        // server needs it typed again.
        let ends = |a: &Account| (a.from_address.clone(), a.username.clone(), a.imap_host.to_lowercase(), a.imap_port, a.imap_security, a.smtp_host.to_lowercase(), a.smtp_port, a.smtp_security);
        let password = change.password.filter(|p| !p.is_empty() && !is_masked(p));
        if password.is_none() && b.is_some_and(|b| b.has_password && ends(b) != ends(&account)) {
            return Err("the mailbox's servers or sign-in changed: enter its password again".into());
        }
        account.has_password = password.is_some() || b.is_some_and(|b| b.has_password);
        Ok(Planned { account, password })
    }

    pub fn save(&self, planned: Planned) -> Result<Account, String> {
        let a = planned.account;
        if let Some(password) = &planned.password {
            self.keys.set(&Self::key(&a.account_id), password)?;
        }
        // Not INSERT OR REPLACE: replacing the row would take the account's drafts with it.
        self.ledger
            .lock()
            .unwrap()
            .connection()
            .execute(
                "INSERT INTO email_accounts (account_id, label, from_address, username, smtp_host, smtp_port, smtp_security, imap_host,
                                             imap_port, imap_security, secret_env_var, enabled, bots_json, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)
                 ON CONFLICT(account_id) DO UPDATE SET label = ?2, from_address = ?3, username = ?4, smtp_host = ?5, smtp_port = ?6,
                     smtp_security = ?7, imap_host = ?8, imap_port = ?9, imap_security = ?10, secret_env_var = ?11, enabled = ?12,
                     bots_json = ?13, updated_at = ?14",
                params![
                    a.account_id,
                    a.label,
                    a.from_address,
                    a.username,
                    a.smtp_host,
                    a.smtp_port,
                    a.smtp_security.word(),
                    a.imap_host,
                    a.imap_port,
                    a.imap_security.word(),
                    a.secret_env_var,
                    a.enabled,
                    serde_json::to_string(&a.bot_ids).unwrap_or_default(),
                    a.updated_at.to_rfc3339(),
                ],
            )
            .map_err(|e| format!("couldn't save the mailbox: {e}"))?;
        self.get(&a.account_id)
    }

    /// Forgets a mailbox, its password and its drafts.
    pub fn remove(&self, id: &str) -> Result<(), String> {
        self.get(id)?;
        self.keys.remove(&Self::key(id))?;
        let guard = self.ledger.lock().unwrap();
        let conn = guard.connection();
        conn.execute("DELETE FROM email_outbox WHERE account_id = ?1", params![id])
            .and_then(|_| conn.execute("DELETE FROM email_accounts WHERE account_id = ?1", params![id]))
            .map(|_| ())
            .map_err(|e| format!("couldn't remove the mailbox: {e}"))
    }
}
