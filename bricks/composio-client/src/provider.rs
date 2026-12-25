//! What the person sets up, and the three tools a bot gets.

use std::sync::{Arc, Mutex};

use approval_port::fence_untrusted;
use async_trait::async_trait;
use keys_port::{KeyStorePort, ends};
use reqwest::Method;
use serde_json::{Value, json};
use sql_ledger::SqlLedger;
use turn_port::{ApprovalAnswer, ApprovalAsk, ApprovalAskPort, ToolContext, ToolDef, ToolOutput, ToolProviderPort};
use uuid::Uuid;

use crate::api::{Api, plain};
use crate::store::{ComposioApp, Store, migrations};

const KEY: &str = "composio/key";
const MOST_ANSWER: usize = 30_000;
const READ_VERBS: [&str; 12] = ["GET", "LIST", "FETCH", "SEARCH", "READ", "FIND", "RETRIEVE", "LOOKUP", "DOWNLOAD", "VIEW", "CHECK", "COUNT"];

pub struct ComposioApps {
    api: Api,
    store: Store,
    keys: Arc<dyn KeyStorePort>,
    ask: Arc<dyn ApprovalAskPort>,
}

/// Whether a tool only reads: tagged so, or its verb reads.
pub fn reads(slug: &str, toolkit: &str, tags: &[String]) -> bool {
    if tags.iter().any(|t| t == "destructiveHint") {
        return false;
    }
    if tags.iter().any(|t| t == "readOnlyHint") {
        return true;
    }
    let action = slug.strip_prefix(&format!("{}_", toolkit.to_uppercase())).unwrap_or_else(|| slug.split_once('_').map_or("", |(_, a)| a));
    action.split('_').next().is_some_and(|verb| READ_VERBS.contains(&verb))
}

fn tags(tool: &Value) -> Vec<String> {
    tool["tags"].as_array().into_iter().flatten().filter_map(|t| t.as_str().map(str::to_string)).collect()
}

fn cut(text: &str, most: usize) -> String {
    text.chars().take(most).collect()
}

struct ToolInfo {
    toolkit: String,
    description: String,
    reads: bool,
    inputs: Value,
}

impl ComposioApps {
    /// `base` is Composio's address (`DEFAULT_API`), or a stand-in's.
    pub fn new(ledger: Arc<Mutex<SqlLedger>>, keys: Arc<dyn KeyStorePort>, ask: Arc<dyn ApprovalAskPort>, http: reqwest::Client, base: &str) -> Result<Self, sql_ledger::LedgerError> {
        ledger.lock().unwrap().apply_migrations(&migrations())?;
        Ok(Self { api: Api { http, base: base.trim_end_matches('/').into() }, store: Store(ledger), keys, ask })
    }

    fn key(&self) -> Result<String, String> {
        self.keys.get(KEY)?.ok_or_else(|| "add the Composio key first".into())
    }

    async fn accounts(&self, key: &str) -> Result<Vec<Value>, String> {
        let (user, _) = self.store.account().ok_or("add the Composio key first")?;
        self.api.all(key, "/api/v3/connected_accounts", &[("user_ids", &user), ("limit", "100")]).await
    }

    // ---- The person's side ----

    /// The connection, its apps with their accounts, and the key's last four characters.
    pub async fn view(&self) -> Result<Value, String> {
        let Some(key) = self.keys.get(KEY)? else { return Ok(json!({ "connected": false, "apps": [] })) };
        let (list, problem) = match self.accounts(&key).await {
            Ok(list) => (list, None),
            Err(why) => (vec![], Some(why)),
        };
        let apps: Vec<Value> = self
            .store
            .apps()
            .into_iter()
            .map(|a| {
                let mine: Vec<Value> = list.iter().filter(|x| x["toolkit"]["slug"] == a.toolkit.as_str()).map(|x| json!({ "id": x["id"], "alias": x["alias"], "status": x["status"] })).collect();
                json!({ "toolkit": a.toolkit, "name": a.name, "bot_ids": a.bot_ids, "accounts": mine })
            })
            .collect();
        Ok(json!({ "connected": true, "key": ends(&key), "apps": apps, "problem": problem }))
    }

    async fn session(&self, key: &str, user: &str) -> Result<String, String> {
        let body = json!({ "user_id": user, "manage_connections": { "enable": false }, "workbench": { "enable": false } });
        let made = self.api.call(key, Method::POST, "/api/v3/tool_router/session", &[], Some(body)).await?;
        made["session_id"].as_str().map(str::to_string).ok_or_else(|| "Composio didn't make a session".into())
    }

    /// Saves the project key once Composio takes it.
    pub async fn connect_key(&self, key: &str) -> Result<(), String> {
        let key = key.trim();
        if key.is_empty() {
            return Err("the Composio project key is missing".into());
        }
        if key.starts_with("ck_") {
            return Err("that's a personal key (ck_); Catbot needs the project key from your project's API Keys page, starting ak_".into());
        }
        let user = self.store.account().map(|a| a.0).unwrap_or_else(|| format!("catbot-{}", Uuid::new_v4().simple()));
        let session = self.session(key, &user).await?;
        self.store.set_account(&user, &session)?;
        self.keys.set(KEY, key)
    }

    /// Forgets the key. The apps stay connected in the Composio project, for if the key comes back.
    pub fn forget_key(&self) -> Result<(), String> {
        self.keys.remove(KEY)
    }

    /// Apps Composio offers, most used first.
    pub async fn toolkits(&self, search: &str) -> Result<Vec<Value>, String> {
        let found = self.api.call(&self.key()?, Method::GET, "/api/v3/toolkits", &[("search", search.trim()), ("limit", "30"), ("sort_by", "usage")], None).await?;
        let items = found["items"].as_array().cloned().unwrap_or_default();
        Ok(items.iter().map(|t| json!({ "toolkit": t["slug"], "name": t["name"], "description": t["meta"]["description"].as_str().map(|d| cut(d, 160)) })).collect())
    }

    /// Starts connecting an app: the page to open in the browser, where the person signs in.
    pub async fn connect_app(&self, toolkit: &str, name: Option<&str>, alias: Option<&str>) -> Result<Value, String> {
        let key = self.key()?;
        let toolkit = plain(&toolkit.to_lowercase())?;
        let (user, mut session) = self.store.account().ok_or("add the Composio key first")?;
        if session.is_empty() {
            session = self.session(&key, &user).await?;
            self.store.set_account(&user, &session)?;
        }
        let mut ask = json!({ "toolkit": toolkit });
        if let Some(alias) = alias.map(str::trim).filter(|a| !a.is_empty()) {
            ask["alias"] = json!(alias);
        }
        let link = self.api.call(&key, Method::POST, &format!("/api/v3/tool_router/session/{session}/link"), &[], Some(ask)).await?;
        let page = link["redirect_url"].as_str().filter(|u| u.starts_with("https://")).ok_or("Composio gave no page to sign in on")?;
        self.store.add(&toolkit, name.map(str::trim).filter(|n| !n.is_empty()).unwrap_or(&toolkit))?;
        Ok(json!({ "redirect_url": page, "account": link["connected_account_id"] }))
    }

    pub fn set_bots(&self, toolkit: &str, bots: &[String]) -> Result<(), String> {
        if !self.store.apps().iter().any(|a| a.toolkit == toolkit) {
            return Err("there's no such app".into());
        }
        self.store.set_bots(toolkit, bots)
    }

    /// Disconnects an app and its accounts, at Composio too.
    pub async fn remove_app(&self, toolkit: &str) -> Result<(), String> {
        let key = self.key()?;
        for account in self.accounts(&key).await?.iter().filter(|a| a["toolkit"]["slug"] == toolkit) {
            self.drop_account(&key, account["id"].as_str().unwrap_or_default()).await?;
        }
        self.store.remove(toolkit)
    }

    pub async fn remove_account(&self, id: &str) -> Result<(), String> {
        let key = self.key()?;
        if !self.accounts(&key).await?.iter().any(|a| a["id"] == id) {
            return Err("there's no such account".into());
        }
        self.drop_account(&key, id).await
    }

    async fn drop_account(&self, key: &str, id: &str) -> Result<(), String> {
        self.api.call(key, Method::DELETE, &format!("/api/v3/connected_accounts/{}", plain(id)?), &[], None).await.map(|_| ())
    }

    // ---- The bots' side ----

    fn apps_of(&self, bot_id: &str) -> Vec<ComposioApp> {
        self.store.apps().into_iter().filter(|a| a.bot_ids.iter().any(|b| b == bot_id)).collect()
    }

    async fn tool_info(&self, key: &str, slug: &str) -> Result<ToolInfo, String> {
        let found = self.api.call(key, Method::GET, "/api/v3.1/tools", &[("tool_slugs", slug)], None).await?;
        let item = found["items"].as_array().and_then(|i| i.iter().find(|t| t["slug"] == slug)).cloned().ok_or_else(|| format!("Composio has no tool {slug}; find one with app_tools_find"))?;
        let toolkit = item["toolkit"]["slug"].as_str().unwrap_or_default().to_string();
        Ok(ToolInfo { reads: reads(slug, &toolkit, &tags(&item)), toolkit, description: item["description"].as_str().unwrap_or_default().into(), inputs: item["input_parameters"].clone() })
    }

    /// The account to run a tool as: the one named, or the app's only working one. Its id and name.
    async fn account_for(&self, key: &str, toolkit: &str, named: &str) -> Result<(String, String), String> {
        let all = self.accounts(key).await?;
        let label = |a: &Value| a["alias"].as_str().or(a["id"].as_str()).unwrap_or("?").to_string();
        let working: Vec<&Value> = all.iter().filter(|a| a["toolkit"]["slug"] == toolkit && a["status"] == "ACTIVE").collect();
        let one = match working.as_slice() {
            [] => return Err(format!("{toolkit} isn't connected, or its sign-in ran out; ask the person to connect it in Settings, Apps")),
            list if !named.is_empty() => list.iter().find(|a| a["alias"] == named || a["id"] == named).ok_or_else(|| format!("{toolkit} has no working account {named:?}"))?,
            [one] => one,
            several => return Err(format!("{toolkit} has several accounts; name one as account: {}", several.iter().map(|a| label(a)).collect::<Vec<_>>().join(", "))),
        };
        Ok((plain(one["id"].as_str().unwrap_or_default())?, label(one)))
    }

    async fn find(&self, key: &str, mine: &[ComposioApp], args: &Value) -> Result<String, String> {
        let toolkit = args["app"].as_str().unwrap_or_default().trim().to_lowercase();
        if !mine.iter().any(|a| a.toolkit == toolkit) {
            return Err(format!("you may not use {toolkit:?}; yours are {}", mine.iter().map(|a| a.toolkit.as_str()).collect::<Vec<_>>().join(", ")));
        }
        let mut query = vec![("toolkit_slug", toolkit.as_str()), ("limit", "25")];
        if let Some(q) = args["query"].as_str().map(str::trim).filter(|q| !q.is_empty()) {
            query.push(("query", q));
        }
        let found = self.api.call(key, Method::GET, "/api/v3.1/tools", &query, None).await?;
        let mut lines: Vec<String> = found["items"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|t| {
                let slug = t["slug"].as_str().unwrap_or_default();
                let how = if reads(slug, &toolkit, &tags(t)) { "reads" } else { "asks first" };
                format!("{slug} ({how}): {}", cut(t["description"].as_str().unwrap_or_default(), 200))
            })
            .collect();
        if lines.is_empty() {
            lines.push(format!("No {toolkit} tools match."));
        }
        let accounts: Vec<String> = self.accounts(key).await.unwrap_or_default().iter().filter(|a| a["toolkit"]["slug"] == toolkit.as_str() && a["status"] == "ACTIVE").filter_map(|a| a["alias"].as_str().or(a["id"].as_str()).map(str::to_string)).collect();
        if accounts.len() > 1 {
            lines.push(format!("Accounts (name one as account): {}", accounts.join(", ")));
        }
        Ok(lines.join("\n"))
    }

    async fn run(&self, ctx: &ToolContext, key: &str, mine: &[ComposioApp], args: &Value) -> Result<String, String> {
        let slug = plain(args["tool"].as_str().unwrap_or_default())?;
        let arguments = if args["arguments"].is_object() { args["arguments"].clone() } else { json!({}) };
        let info = self.tool_info(key, &slug).await?;
        let app = mine.iter().find(|a| a.toolkit == info.toolkit).ok_or_else(|| format!("you may not use {}", info.toolkit))?;
        let (account, label) = self.account_for(key, &info.toolkit, args["account"].as_str().unwrap_or_default().trim()).await?;
        if !info.reads {
            let detail = format!("App: {}\nTool: {slug}\nAccount: {label}\nWhat it says it does: {}\n\n{}", app.name, info.description, serde_json::to_string_pretty(&arguments).unwrap_or_default());
            let answer = self
                .ask
                .ask(ApprovalAsk {
                    ask_id: Uuid::new_v4(),
                    turn_id: ctx.turn_id,
                    thread_id: ctx.thread_id,
                    bot_id: ctx.bot_id.clone(),
                    action_kind: format!("app.call:composio:{slug}"),
                    summary: format!("Use {}: {slug}", app.name),
                    detail,
                    choices: vec![],
                })
                .await;
            if !answer.allows() {
                return Err(match answer {
                    ApprovalAnswer::Deny { reason: Some(why) } => format!("The person said no: {why}"),
                    _ => "The person said no. Don't ask again unless they bring it up.".into(),
                });
            }
            // The answer may have taken a while; the app may have been taken away.
            if !self.apps_of(&ctx.bot_id).iter().any(|a| a.toolkit == info.toolkit) {
                return Err(format!("{} was switched off for you meanwhile, so nothing was done", app.name));
            }
        }
        let (user, _) = self.store.account().ok_or("Composio isn't set up any more")?;
        let body = json!({ "user_id": user, "connected_account_id": account, "arguments": arguments });
        let done = self.api.call(&self.key()?, Method::POST, &format!("/api/v3.1/tools/execute/{slug}"), &[], Some(body)).await?;
        if done["successful"] != true {
            return Err(cut(done["error"].as_str().unwrap_or("it failed"), 2000));
        }
        let text = serde_json::to_string_pretty(&done["data"]).unwrap_or_default();
        Ok(if text.chars().count() > MOST_ANSWER { cut(&text, MOST_ANSWER) + "\n(cut short)" } else { text })
    }
}

#[async_trait]
impl ToolProviderPort for ComposioApps {
    fn provider_id(&self) -> &str {
        "composio-client"
    }

    async fn tools(&self, ctx: &ToolContext) -> Vec<ToolDef> {
        let mine = self.apps_of(&ctx.bot_id);
        if mine.is_empty() || self.key().is_err() {
            return vec![];
        }
        let names = mine.iter().map(|a| format!("{} ({})", a.name, a.toolkit)).collect::<Vec<_>>().join(", ");
        let def = |name: &str, description: String, parameters: Value| ToolDef { name: name.into(), description, parameters };
        vec![
            def(
                "app_tools_find",
                format!("Find the tools of a connected app you may use: {names}. Give app (its id in brackets) and what you want to do as query. Each tool says whether it only reads (runs at once) or asks the person first."),
                json!({ "type": "object", "properties": { "app": { "type": "string" }, "query": { "type": "string", "description": "What you want to do, in a few words." } }, "required": ["app"] }),
            ),
            def(
                "app_tool_inputs",
                "The inputs a connected app's tool takes (from app_tools_find), as a JSON schema.".into(),
                json!({ "type": "object", "properties": { "tool": { "type": "string" } }, "required": ["tool"] }),
            ),
            def(
                "app_tool_run",
                "Run a connected app's tool with its inputs. One that only reads runs at once; for any other the person sees exactly what you asked for and approves it first. If the app has several accounts, name one as account.".into(),
                json!({ "type": "object", "properties": { "tool": { "type": "string" }, "arguments": { "type": "object" }, "account": { "type": "string", "description": "Which account, by its label, when the app has several." } }, "required": ["tool", "arguments"] }),
            ),
        ]
    }

    async fn call(&self, ctx: &ToolContext, tool: &str, args: &Value) -> ToolOutput {
        let work = async {
            let key = self.key().map_err(|_| "Composio isn't set up".to_string())?;
            let mine = self.apps_of(&ctx.bot_id);
            if mine.is_empty() {
                return Err("no app connected through Composio is switched on for you".into());
            }
            match tool {
                "app_tools_find" => self.find(&key, &mine, args).await,
                "app_tool_inputs" => {
                    let slug = plain(args["tool"].as_str().unwrap_or_default())?;
                    let info = self.tool_info(&key, &slug).await?;
                    if !mine.iter().any(|a| a.toolkit == info.toolkit) {
                        return Err(format!("you may not use {}", info.toolkit));
                    }
                    Ok(format!("{slug} ({}): {}\n{}", if info.reads { "reads" } else { "asks first" }, info.description, serde_json::to_string_pretty(&info.inputs).unwrap_or_default()))
                }
                "app_tool_run" => self.run(ctx, &key, &mine, args).await,
                other => Err(format!("unknown tool {other}")),
            }
        };
        match work.await {
            Ok(text) => ToolOutput::ok(fence_untrusted("connected app", &text)),
            Err(why) => ToolOutput::failed(why),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::reads;

    #[test]
    fn reading_tools_are_told_from_writing_ones() {
        assert!(reads("GMAIL_FETCH_EMAILS", "gmail", &[]));
        assert!(reads("GOOGLECALENDAR_EVENTS_LIST", "googlecalendar", &["readOnlyHint".into()]));
        assert!(!reads("GOOGLECALENDAR_EVENTS_LIST", "googlecalendar", &[]), "EVENTS isn't a verb");
        assert!(!reads("GMAIL_SEND_EMAIL", "gmail", &[]));
        assert!(!reads("GMAIL_CREATE_EMAIL_DRAFT", "gmail", &[]), "a draft writes");
        assert!(!reads("OUTLOOK_LIST_MESSAGES", "outlook", &["destructiveHint".into()]));
    }
}
