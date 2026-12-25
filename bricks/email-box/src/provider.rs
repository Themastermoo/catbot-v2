//! The brick itself: what the person sets up, sending, and the bots' tools.

use std::sync::{Arc, Mutex};

use approval_port::fence_untrusted;
use async_trait::async_trait;
use keys_port::KeyStorePort;
use serde_json::{Value, json};
use sql_ledger::SqlLedger;
use turn_port::{ApprovalAnswer, ApprovalAsk, ApprovalAskPort, ToolContext, ToolDef, ToolOutput, ToolProviderPort};
use uuid::Uuid;

use crate::accounts::{Account, AccountChange, Accounts, Mailbox, migrations};
use crate::imap::{self, Arrived};
use crate::outbox::{Draft, NewDraft, Outbox};
use crate::smtp;

pub struct EmailBox {
    accounts: Accounts,
    outbox: Arc<Outbox>,
    ask: Arc<dyn ApprovalAskPort>,
}

fn addresses(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Array(list) => list.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", "),
        _ => String::new(),
    }
}

impl EmailBox {
    pub fn new(ledger: Arc<Mutex<SqlLedger>>, keys: Arc<dyn KeyStorePort>, ask: Arc<dyn ApprovalAskPort>) -> Result<Self, sql_ledger::LedgerError> {
        ledger.lock().unwrap().apply_migrations(&migrations())?;
        let outbox = Arc::new(Outbox(Arc::clone(&ledger)));
        outbox.settle()?;
        Ok(Self { accounts: Accounts { ledger, keys }, outbox, ask })
    }

    // ---- The person's side ----

    pub fn accounts(&self) -> Result<Vec<Account>, String> {
        self.accounts.list()
    }

    /// Adds or changes a mailbox. New servers or a new password are tried first, and kept only
    /// when the mailbox lets Catbot in.
    pub async fn save_account(&self, id: &str, change: AccountChange) -> Result<Account, String> {
        let planned = self.accounts.plan(id, change)?;
        if let Some(password) = &planned.password {
            Self::try_mailbox(&Accounts::with_password(&planned.account, password.clone())).await?;
        }
        self.accounts.save(planned)
    }

    async fn try_mailbox(m: &Mailbox) -> Result<(), String> {
        if !m.imap_host.is_empty() {
            let _ = imap::open(m).await?.logout().await;
        }
        smtp::check(m).await
    }

    /// Signs in to both servers; nothing is read or sent.
    pub async fn test_account(&self, id: &str) -> Result<(), String> {
        Self::try_mailbox(&self.accounts.mailbox(&self.accounts.get(id)?)?).await
    }

    pub fn remove_account(&self, id: &str) -> Result<(), String> {
        self.accounts.remove(id)
    }

    pub fn drafts(&self) -> Result<Vec<Draft>, String> {
        self.outbox.list()
    }

    pub fn add_draft(&self, draft: NewDraft) -> Result<Draft, String> {
        self.accounts.get(&draft.account_id)?;
        self.outbox.add(draft)
    }

    pub fn reject_draft(&self, id: Uuid) -> Result<Draft, String> {
        if !self.outbox.turn(id, &["draft", "failed"], "rejected", None)? {
            return Err(format!("it can't be turned down any more: it is {}", self.outbox.get(id)?.status));
        }
        self.outbox.get(id)
    }

    /// Sends a draft the person said yes to. Two yeses at once still send it once.
    pub async fn send_draft(&self, id: Uuid) -> Result<Draft, String> {
        let waiting = self.outbox.get(id)?;
        let mailbox = self.accounts.mailbox(&self.accounts.get(&waiting.account_id)?)?;
        let draft = self.outbox.claim(id)?;
        let outbox = Arc::clone(&self.outbox);
        // On its own, so that a stopped turn or a closed page can't cut it off half sent.
        let work = tokio::spawn(async move {
            let gone = smtp::send(&mailbox, &draft).await;
            let (state, problem) = match &gone {
                Ok(()) => ("sent", None),
                Err(e) if e.surely => ("failed", Some(e.why.clone())),
                Err(e) => ("unsure", Some(format!("{}. It may have been sent: look in the mailbox's Sent folder", e.why))),
            };
            outbox.turn(id, &["sending"], state, problem.as_deref())?;
            problem.map_or(Ok(()), Err)
        });
        work.await.map_err(|_| "sending broke off; look in the mailbox's Sent folder".to_string())??;
        self.outbox.get(id)
    }

    /// What came into a folder since `last` (for triggers). With no `last` it only notes where things stand.
    pub async fn arrived(&self, account_id: &str, folder: &str, last: Option<(u32, u32)>, query: &str, most: usize) -> Result<Arrived, String> {
        let m = self.accounts.mailbox(&self.accounts.get(account_id)?)?;
        imap::arrived(&m, folder, last, query, most).await
    }

    // ---- The bots' side ----

    fn of_bot(&self, bot_id: &str) -> Vec<Account> {
        let mut mine = self.accounts.list().unwrap_or_default();
        mine.retain(|a| a.enabled && a.bot_ids.iter().any(|b| b == bot_id));
        mine
    }

    /// The mailbox a call means: the one named, or the bot's only one.
    fn meant(&self, bot_id: &str, args: &Value) -> Result<Account, String> {
        let mine = self.of_bot(bot_id);
        let named = args["account"].as_str().map(str::trim).unwrap_or_default();
        if named.is_empty() && mine.len() == 1 {
            return Ok(mine[0].clone());
        }
        let addresses = mine.iter().map(|a| a.from_address.as_str()).collect::<Vec<_>>().join(", ");
        mine.iter()
            .find(|a| !named.is_empty() && (a.from_address.eq_ignore_ascii_case(named) || a.account_id == named))
            .cloned()
            .ok_or_else(|| if mine.is_empty() { "no mailbox is switched on for you".into() } else { format!("which mailbox? give account as one of: {addresses}") })
    }

    /// `mail_send`: a card with exactly what would go, sent only after a yes.
    async fn propose(&self, ctx: &ToolContext, account: &Account, m: &Mailbox, args: &Value) -> Result<String, String> {
        let mut new = NewDraft {
            account_id: account.account_id.clone(),
            bot_id: ctx.bot_id.clone(),
            to_address: addresses(&args["to"]),
            cc_address: addresses(&args["cc"]),
            subject: args["subject"].as_str().unwrap_or_default().trim().into(),
            body: args["body"].as_str().unwrap_or_default().trim().into(),
            ..Default::default()
        };
        if let Some(uid) = args["reply_to"].as_u64().or_else(|| args["reply_to"].as_str().and_then(|s| s.trim().parse().ok())) {
            let (sender, subject, id, refs) = imap::original(m, &imap::folder_of(args)?, uid).await?;
            if new.to_address.trim().is_empty() {
                new.to_address = sender;
            }
            if new.subject.is_empty() {
                new.subject = if subject.to_lowercase().starts_with("re:") { subject } else { format!("Re: {subject}") };
            }
            (new.in_reply_to, new.reply_refs) = (id, refs);
        }
        let d = self.outbox.add(new)?;
        let mut detail = format!("From: {}\nTo: {}\n", account.from_address, d.to_address);
        if !d.cc_address.is_empty() {
            detail.push_str(&format!("Cc: {}\n", d.cc_address));
        }
        detail.push_str(&format!("Subject: {}\n", if d.subject.is_empty() { "(no subject)" } else { &d.subject }));
        if !d.in_reply_to.is_empty() {
            detail.push_str("A reply, in the same conversation\n");
        }
        detail.push_str(&format!("\n{}", d.body));
        let answer = self
            .ask
            .ask(ApprovalAsk {
                ask_id: Uuid::new_v4(),
                turn_id: ctx.turn_id,
                thread_id: ctx.thread_id,
                bot_id: ctx.bot_id.clone(),
                // This one draft: "Always" must not let the next email go unseen.
                action_kind: format!("email.send:{}", d.draft_id),
                summary: format!("Send “{}” to {}", if d.subject.is_empty() { "(no subject)" } else { &d.subject }, d.to_address),
                detail,
                choices: vec![],
            })
            .await;
        if !answer.allows() {
            let _ = self.reject_draft(d.draft_id);
            return Err(match answer {
                ApprovalAnswer::Deny { reason: Some(why) } => format!("It wasn't sent. The person said no: {why}"),
                _ => "It wasn't sent: the person said no. Don't offer it again unless they bring it up.".into(),
            });
        }
        if self.meant(&ctx.bot_id, &json!({ "account": account.account_id })).is_err() {
            return Err("It wasn't sent: the mailbox was switched off for you meanwhile.".into());
        }
        self.send_draft(d.draft_id).await.map(|d| format!("Sent to {}.", d.to_address)).map_err(|why| format!("It wasn't sent for certain: {why}. Tell the person; don't send it again yourself."))
    }
}

#[async_trait]
impl ToolProviderPort for EmailBox {
    fn provider_id(&self) -> &str {
        "email-box"
    }

    async fn tools(&self, ctx: &ToolContext) -> Vec<ToolDef> {
        let mine = self.of_bot(&ctx.bot_id);
        if mine.is_empty() {
            return vec![];
        }
        let whose = mine.iter().map(|a| a.from_address.as_str()).collect::<Vec<_>>().join(", ");
        let folder = json!({ "type": "string", "description": "A folder; INBOX if left out (mail_folders lists them)." });
        let def = |name: &str, description: String, mut properties: Value, required: &[&str]| {
            if mine.len() > 1 {
                properties["account"] = json!({ "type": "string", "description": format!("Which mailbox: {whose}") });
            }
            ToolDef { name: name.into(), description, parameters: json!({ "type": "object", "properties": properties, "required": required }) }
        };
        vec![
            def(
                "mail_search",
                format!("Search the person's mailbox ({whose}), newest first. query takes words and from:, to:, subject:, since:YYYY-MM-DD, before:YYYY-MM-DD and unread; leave it out for the newest mail. Each result has an id for mail_read. Reading doesn't mark anything read."),
                json!({ "query": { "type": "string" }, "folder": folder, "limit": { "type": "integer", "description": "At most this many (20 if left out, 50 at most)." } }),
                &[],
            ),
            def(
                "mail_read",
                "Read one message from the person's mailbox: who it's from and to, the subject, the text and the attachments' names.".into(),
                json!({ "id": { "type": "integer", "description": "The id from mail_search." }, "folder": folder }),
                &["id"],
            ),
            def("mail_folders", "List the folders in the person's mailbox.".into(), json!({}), &[]),
            def(
                "mail_send",
                format!("Send an email from the person's mailbox ({whose}). The person sees exactly what you wrote and approves it first. To reply, give reply_to (the id from mail_search) and the reply goes in that conversation. Write it as the person would, in plain text."),
                json!({
                    "to": { "type": "array", "items": { "type": "string" }, "description": "Addresses, like ann@example.com or Ann <ann@example.com>. A reply goes to the sender if left out." },
                    "cc": { "type": "array", "items": { "type": "string" } },
                    "subject": { "type": "string", "description": "A reply keeps the original's (with Re:) if left out." },
                    "body": { "type": "string" },
                    "reply_to": { "type": "integer", "description": "The id of the message this answers." },
                    "folder": folder,
                }),
                &["body"],
            ),
        ]
    }

    async fn call(&self, ctx: &ToolContext, tool: &str, args: &Value) -> ToolOutput {
        let work = async {
            let account = self.meant(&ctx.bot_id, args)?;
            let m = self.accounts.mailbox(&account)?;
            let fenced = |text: String| fence_untrusted("email", &text);
            match tool {
                "mail_search" => imap::search(&m, args).await.map(fenced),
                "mail_read" => imap::read(&m, args).await.map(fenced),
                "mail_folders" => imap::folders(&m).await.map(fenced),
                "mail_send" => self.propose(ctx, &account, &m, args).await,
                other => Err(format!("unknown mail tool {other}")),
            }
        };
        match work.await {
            Ok(text) => ToolOutput::ok(text),
            Err(why) => ToolOutput::failed(why),
        }
    }
}
