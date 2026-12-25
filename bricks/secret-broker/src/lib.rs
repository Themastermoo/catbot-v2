//! Secrets from 1Password, handed over unseen (`secrets.broker/v1`).
//!
//! The person connects a service account that reads a vault made for bots, and ticks bots. A
//! ticked bot sees names and references (`op://Vault/Item/field`), never values. The brick that
//! runs a bot's command asks for the values here ([`Broker::read`]) just before it hands them
//! over, and blanks them out of the answer ([`scrub`]). Every use is noted.

mod op;

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use chrono::Utc;
use keys_port::{KeyStorePort, ends};
use rusqlite::{OptionalExtension, params};
use serde::Deserialize;
use serde_json::{Value, json};
use sql_ledger::{SqlLedger, SqlMigration};
use turn_port::{ToolContext, ToolDef, ToolOutput, ToolProviderPort};

pub const CONTRACT: &str = "secrets.broker/v1";
const TOKEN: &str = "secrets/1password";
const MOST_USES: i64 = 200;
/// The most secrets one command gets.
const MOST_AT_ONCE: usize = 20;

pub fn migrations() -> Vec<SqlMigration> {
    vec![SqlMigration {
        block_id: "secrets".into(),
        revision: 1,
        description: "create secrets_settings and secrets_uses; no value is ever kept".into(),
        sql: "CREATE TABLE secrets_settings (
                  id INTEGER PRIMARY KEY CHECK (id = 1),
                  bots_json TEXT NOT NULL DEFAULT '[]',
                  vaults_json TEXT NOT NULL DEFAULT '[]'
              );
              INSERT INTO secrets_settings (id) VALUES (1);
              CREATE TABLE secrets_uses (
                  use_id INTEGER PRIMARY KEY AUTOINCREMENT,
                  at TEXT NOT NULL,
                  bot_id TEXT NOT NULL,
                  reference TEXT NOT NULL,
                  how TEXT NOT NULL
              );"
        .into(),
    }]
}

/// A secret for a command: its variable's name, and its value.
pub type Secret = (String, String);

/// What to change. `token: null` disconnects.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct Connection {
    pub token: Option<String>,
}

pub struct Broker {
    ledger: Arc<Mutex<SqlLedger>>,
    keys: Arc<dyn KeyStorePort>,
    /// The 1Password program and the words before its own (a stand-in in tests); None looks for `op`.
    program: Option<Vec<String>>,
}

impl Broker {
    pub fn new(ledger: Arc<Mutex<SqlLedger>>, keys: Arc<dyn KeyStorePort>, program: Option<Vec<String>>) -> Result<Self, sql_ledger::LedgerError> {
        ledger.lock().unwrap().apply_migrations(&migrations())?;
        Ok(Self { ledger, keys, program })
    }

    fn list_in(&self, column: &str) -> Vec<String> {
        let guard = self.ledger.lock().unwrap();
        let row: Option<String> = guard.connection().query_row(&format!("SELECT {column} FROM secrets_settings"), [], |r| r.get(0)).optional().ok().flatten();
        row.and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
    }

    fn keep_in(&self, column: &str, list: &[String]) -> Result<(), String> {
        let text = serde_json::to_string(list).unwrap_or_default();
        self.ledger.lock().unwrap().connection().execute(&format!("UPDATE secrets_settings SET {column} = ?1"), params![text]).map(|_| ()).map_err(|e| format!("couldn't save it: {e}"))
    }

    fn token(&self) -> Result<Option<String>, String> {
        self.keys.get(TOKEN)
    }

    async fn op(&self, args: &[&str]) -> Result<String, String> {
        let token = self.token()?.ok_or("1Password isn't connected")?;
        op::run(self.program.as_deref(), &token, args).await
    }

    // ---- The person's side ----

    pub fn view(&self) -> Result<Value, String> {
        let token = self.token()?;
        Ok(json!({
            "program": op::found(self.program.as_deref()).is_some(),
            "connected": token.is_some(),
            "token": token.as_deref().map(ends),
            "bot_ids": self.list_in("bots_json"),
            "vaults": self.list_in("vaults_json"),
            "uses": self.uses(),
        }))
    }

    /// Connects (1Password checks the token first), or forgets the token.
    pub async fn connect(&self, c: Connection) -> Result<(), String> {
        let Some(token) = c.token.map(|t| t.trim().to_string()).filter(|t| !t.is_empty()) else {
            self.keys.remove(TOKEN)?;
            return self.keep_in("vaults_json", &[]);
        };
        if !token.starts_with("ops_") {
            return Err("a service account token starts with ops_ (1Password.com, Developer, Service accounts)".into());
        }
        let listed = op::run(self.program.as_deref(), &token, &["vault", "list", "--format", "json"]).await.map_err(|e| format!("1Password didn't take that token: {}", e.replace(&token, "(the token)")))?;
        let vaults: Vec<Value> = serde_json::from_str(&listed).unwrap_or_default();
        self.keys.set(TOKEN, &token)?;
        self.keep_in("vaults_json", &vaults.iter().filter_map(|v| v["name"].as_str().map(str::to_string)).collect::<Vec<_>>())
    }

    pub fn set_bots(&self, bots: &[String]) -> Result<(), String> {
        self.keep_in("bots_json", bots)
    }

    fn uses(&self) -> Vec<Value> {
        let guard = self.ledger.lock().unwrap();
        let read = || {
            let mut stmt = guard.connection().prepare("SELECT at, bot_id, reference, how FROM secrets_uses ORDER BY use_id DESC LIMIT 20")?;
            stmt.query_map([], |r| Ok(json!({ "at": r.get::<_, String>(0)?, "bot_id": r.get::<_, String>(1)?, "reference": r.get::<_, String>(2)?, "how": r.get::<_, String>(3)? })))?.collect::<rusqlite::Result<Vec<_>>>()
        };
        read().unwrap_or_default()
    }

    fn note(&self, bot_id: &str, reference: &str, how: &str) -> Result<(), String> {
        let guard = self.ledger.lock().unwrap();
        let conn = guard.connection();
        conn.execute("INSERT INTO secrets_uses (at, bot_id, reference, how) VALUES (?1, ?2, ?3, ?4)", params![Utc::now().to_rfc3339(), bot_id, reference, how])
            .and_then(|_| conn.execute("DELETE FROM secrets_uses WHERE use_id <= (SELECT MAX(use_id) FROM secrets_uses) - ?1", params![MOST_USES]))
            .map(|_| ())
            .map_err(|e| format!("the use couldn't be noted: {e}"))
    }

    // ---- For the brick that hands them over ----

    /// Whether a bot may use secrets: 1Password is connected and the person ticked it.
    pub fn allowed(&self, bot_id: &str) -> bool {
        self.list_in("bots_json").iter().any(|b| b == bot_id) && self.token().is_ok_and(|t| t.is_some())
    }

    /// The values of these secrets (name and reference), each use noted. `how` says where they
    /// go: "command" or "file". A use that can't be noted isn't given out.
    pub async fn read(&self, bot_id: &str, wanted: &[(String, String)], how: &str) -> Result<Vec<Secret>, String> {
        if wanted.is_empty() {
            return Ok(vec![]);
        }
        if !self.allowed(bot_id) {
            return Err("you can't use secrets: the person hasn't allowed it for you".into());
        }
        if wanted.len() > MOST_AT_ONCE {
            return Err(format!("at most {MOST_AT_ONCE} secrets at once"));
        }
        for (name, reference) in wanted {
            if !good_name(name) {
                return Err(format!("{name} can't be a variable's name"));
            }
            if !good_reference(reference) {
                return Err(format!("{name}: a secret is named like op://Vault/Item/field (see secrets_list)"));
            }
        }
        let mut found = Vec::new();
        for (name, reference) in wanted {
            self.note(bot_id, reference, how)?;
            let value = self.op(&["read", "--no-newline", reference]).await.map_err(|e| format!("couldn't read {reference}: {e}"))?;
            found.push((name.clone(), value));
        }
        Ok(found)
    }

    async fn list(&self, item: &str) -> Result<String, String> {
        let unread = |_| "1Password's answer didn't read".to_string();
        let items: Vec<Value> = serde_json::from_str(&self.op(&["item", "list", "--format", "json"]).await?).map_err(unread)?;
        let word = |v: &Value| v.as_str().unwrap_or("?").to_string();
        if item.is_empty() {
            let mut lines: Vec<String> = items.iter().map(|i| format!("{} › {} ({})", word(&i["vault"]["name"]), word(&i["title"]), word(&i["category"]).to_lowercase().replace('_', " "))).collect();
            lines.sort();
            return Ok(if lines.is_empty() { "There are no secrets for bots yet.".into() } else { format!("{}\n\nAsk for one item to see its fields and their references.", lines.join("\n")) });
        }
        let found = items.iter().find(|i| i["id"] == item || i["title"].as_str().is_some_and(|t| t.eq_ignore_ascii_case(item))).ok_or_else(|| format!("there's no item called {item}"))?;
        let (id, vault) = (word(&found["id"]), word(&found["vault"]["id"]));
        let detail: Value = serde_json::from_str(&self.op(&["item", "get", &id, "--vault", &vault, "--format", "json"]).await?).map_err(unread)?;
        // Labels, kinds and references only: a value never leaves this function.
        let fields: Vec<String> = detail["fields"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|f| f["reference"].as_str().is_some_and(good_reference))
            .map(|f| format!("{} ({}): {}", word(&f["label"]), word(&f["type"]).to_lowercase(), word(&f["reference"])))
            .collect();
        let title = word(&found["title"]);
        Ok(if fields.is_empty() { format!("{title} has no fields to use.") } else { format!("{title}:\n{}", fields.join("\n")) })
    }
}

/// Whether a name can be an environment variable's. Not one that changes how programs load.
pub fn good_name(name: &str) -> bool {
    let shaped = name.len() <= 64 && name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_') && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    shaped && !name.starts_with("LD_") && name != "PATH"
}

/// Whether text is a secret's reference: `op://Vault/Item/field`, or with a section.
pub fn good_reference(reference: &str) -> bool {
    reference.strip_prefix("op://").is_some_and(|rest| rest.split('/').filter(|p| !p.is_empty()).count() >= 3 && !rest.chars().any(char::is_control))
}

/// Blanks secrets out of text that goes back to a bot, in the forms a command may print them:
/// as they are, line by line, in base64, in hex, and as in a link.
pub fn scrub(text: &str, secrets: &[Secret]) -> String {
    use base64::Engine;
    use base64::engine::general_purpose::{STANDARD, URL_SAFE};
    let mut forms: Vec<(String, String)> = Vec::new();
    for (name, value) in secrets {
        let mut parts = vec![value.clone(), value.trim().to_string()];
        // A key of many lines may come back in pieces; short lines would blank ordinary words.
        parts.extend(value.lines().map(|l| l.trim().to_string()).filter(|l| l.len() >= 8));
        for part in parts.into_iter().filter(|p| p.chars().count() >= 3) {
            let link: String = part.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect();
            let hex: String = part.bytes().map(|b| format!("{b:02x}")).collect();
            let (plain, safe) = (STANDARD.encode(&part), URL_SAFE.encode(&part));
            for form in [plain.trim_end_matches('=').to_string(), safe.trim_end_matches('=').to_string(), plain, safe, hex.to_uppercase(), hex, link.to_lowercase(), link, part] {
                forms.push((form, format!("[secret {name}]")));
            }
        }
    }
    // The longest first, so none is left half blanked.
    forms.sort_by_key(|(form, _)| std::cmp::Reverse(form.len()));
    forms.iter().fold(text.to_string(), |text, (form, blank)| text.replace(form, blank))
}

#[async_trait]
impl ToolProviderPort for Broker {
    fn provider_id(&self) -> &str {
        "secret-broker"
    }

    async fn tools(&self, ctx: &ToolContext) -> Vec<ToolDef> {
        if !self.allowed(&ctx.bot_id) {
            return vec![];
        }
        vec![ToolDef {
            name: "secrets_list".into(),
            description: "List the secrets the person keeps for bots in 1Password: item names, or one item's fields with the reference that names each (op://Vault/Item/field). Values are never shown. Use a reference with computer_run's secrets, or secret_to_file.".into(),
            parameters: json!({ "type": "object", "properties": { "item": { "type": "string", "description": "An item's name or id, to list its fields" } } }),
        }]
    }

    async fn call(&self, ctx: &ToolContext, tool: &str, args: &Value) -> ToolOutput {
        if tool != "secrets_list" || !self.allowed(&ctx.bot_id) {
            return ToolOutput::failed("you can't use secrets");
        }
        match self.list(args["item"].as_str().unwrap_or_default().trim()).await {
            Ok(text) => ToolOutput::ok(text),
            Err(why) => ToolOutput::failed(why),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_references() {
        assert!(good_name("GH_TOKEN") && good_name("_x1") && !good_name("1X") && !good_name("A-B") && !good_name("") && !good_name("LD_PRELOAD"));
        assert!(good_reference("op://Bots/GitHub/password") && good_reference("op://Bots/My Item/section/field"));
        assert!(!good_reference("op://Bots/GitHub") && !good_reference("https://x/y/z") && !good_reference("op://a/b/c\nrm"));
    }

    #[test]
    fn values_are_blanked_in_every_form() {
        let s = vec![("GH".to_string(), "hunter2/secret".to_string()), ("PIN".to_string(), "12".to_string())];
        assert_eq!(scrub("token=hunter2/secret ok 12", &s), "token=[secret GH] ok 12");
        for form in ["aHVudGVyMi9zZWNyZXQ=", "aHVudGVyMi9zZWNyZXQ", "68756e746572322f736563726574", "68756E746572322F736563726574", "hunter2%2Fsecret", "hunter2%2fsecret"] {
            assert_eq!(scrub(form, &s), "[secret GH]", "{form}");
        }
        let key = vec![("KEY".to_string(), "-----BEGIN-----\nabcdefghijk\n-----END-----\n".to_string())];
        assert!(!scrub("line: abcdefghijk", &key).contains("abcdefghijk"));
    }
}
