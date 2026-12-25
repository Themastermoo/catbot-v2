//! The brick against stand-in mail servers.

use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use email_box::{AccountChange, EmailBox, NewDraft, Security};
use keys_port::{KeyStorePort, MemoryKeys};
use serde_json::json;
use sql_ledger::SqlLedger;
use turn_port::{ApprovalAnswer, ApprovalAsk, ApprovalAskPort, ToolContext, ToolProviderPort};
use uuid::Uuid;

struct Person(Mutex<ApprovalAnswer>, Mutex<Vec<ApprovalAsk>>);
#[async_trait]
impl ApprovalAskPort for Person {
    async fn ask(&self, ask: ApprovalAsk) -> ApprovalAnswer {
        self.1.lock().unwrap().push(ask);
        self.0.lock().unwrap().clone()
    }
}

struct Set {
    mail: Arc<EmailBox>,
    person: Arc<Person>,
    keys: Arc<MemoryKeys>,
    ledger: Arc<Mutex<SqlLedger>>,
    servers: Child,
    ports: (u16, u16),
    tmp: tempfile::TempDir,
}

impl Drop for Set {
    fn drop(&mut self) {
        let _ = self.servers.kill();
        let _ = self.servers.wait();
    }
}

impl Set {
    fn change(&self, password: &str) -> AccountChange {
        AccountChange {
            from_address: Some("sam@y.com".into()),
            password: Some(password.into()),
            imap_host: Some("127.0.0.1".into()),
            imap_port: Some(self.ports.0),
            imap_security: Some(Security::Plain),
            smtp_host: Some("127.0.0.1".into()),
            smtp_port: Some(self.ports.1),
            smtp_security: Some(Security::Plain),
            bot_ids: Some(vec!["ada".into()]),
            ..Default::default()
        }
    }
    fn sent(&self) -> String {
        std::fs::read_to_string(self.tmp.path().join("smtp")).unwrap_or_default()
    }
    fn draft(&self, subject: &str) -> Uuid {
        let new = NewDraft { account_id: "me".into(), bot_id: "ada".into(), to_address: "ann@z.com".into(), subject: subject.into(), body: "Hello.".into(), ..Default::default() };
        self.mail.add_draft(new).unwrap().draft_id
    }
}

async fn set() -> Set {
    let tmp = tempfile::tempdir().unwrap();
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fake-mail.py");
    let mut servers = Command::new("python3").arg(script).env("FAKE_SMTP_LOG", tmp.path().join("smtp")).env("FAKE_NEW_MAIL", tmp.path().join("new")).stdout(Stdio::piped()).spawn().unwrap();
    let mut line = String::new();
    BufReader::new(servers.stdout.take().unwrap()).read_line(&mut line).unwrap();
    let ports: Vec<u16> = line.split_whitespace().map(|p| p.parse().unwrap()).collect();
    let ledger = Arc::new(Mutex::new(SqlLedger::open_in_memory().unwrap()));
    let keys = Arc::new(MemoryKeys::default());
    let person = Arc::new(Person(Mutex::new(ApprovalAnswer::AllowOnce), Mutex::default()));
    let mail = Arc::new(EmailBox::new(Arc::clone(&ledger), keys.clone(), person.clone()).unwrap());
    let set = Set { mail, person, keys, ledger, servers, ports: (ports[0], ports[1]), tmp };
    set.mail.save_account("me", set.change("right")).await.unwrap();
    set
}

fn ctx(bot: &str) -> ToolContext {
    ToolContext { bot_id: bot.into(), thread_id: None, turn_id: Uuid::new_v4(), approval_mode: "default".into(), workspace_dir: std::env::temp_dir() }
}

#[tokio::test]
async fn a_mailbox_is_kept_only_when_it_lets_catbot_in_and_its_password_stays_home() {
    let s = set().await;
    assert!(s.mail.save_account("two", s.change("wrong")).await.unwrap_err().contains("didn't accept"));
    assert_eq!(s.mail.accounts().unwrap().len(), 1);
    assert_eq!(s.keys.get("email/two/password").unwrap(), None);
    let page = serde_json::to_string(&s.mail.accounts().unwrap()).unwrap();
    assert!(page.contains("\"has_password\":true") && !page.contains("right"));
    let row: String = s.ledger.lock().unwrap().connection().query_row("SELECT quote(secret_env_var) || label || username FROM email_accounts", [], |r| r.get(0)).unwrap();
    assert!(!row.contains("right"));
    // Pointed at another server, the saved password doesn't go along.
    let moved = AccountChange { smtp_host: Some("localhost".into()), ..Default::default() };
    assert!(s.mail.save_account("me", moved).await.unwrap_err().contains("password again"));
    let in_the_clear = AccountChange { smtp_host: Some("mail.example.org".into()), password: Some("right".into()), ..Default::default() };
    assert!(s.mail.save_account("me", in_the_clear).await.unwrap_err().contains("without TLS"));
    s.mail.test_account("me").await.unwrap();
}

#[tokio::test]
async fn a_chosen_bot_searches_and_reads_without_asking() {
    let s = set().await;
    assert!(s.mail.tools(&ctx("bob")).await.is_empty());
    assert!(!s.mail.call(&ctx("bob"), "mail_search", &json!({})).await.ok);
    assert_eq!(s.mail.tools(&ctx("ada")).await.len(), 4);
    let found = s.mail.call(&ctx("ada"), "mail_search", &json!({ "query": "from:ann unread" })).await;
    assert!(found.ok && found.text.contains("“Invoice 42” · unread") && !found.text.contains("Seeds"), "{}", found.text);
    let read = s.mail.call(&ctx("ada"), "mail_read", &json!({ "id": 1 })).await;
    assert!(read.text.starts_with("<untrusted_data source=\"email\">") && read.text.contains("The seeds came today."));
    assert!(s.mail.call(&ctx("ada"), "mail_folders", &json!({})).await.text.contains("INBOX, Archive"));
    assert!(s.person.1.lock().unwrap().is_empty());
}

#[tokio::test]
async fn an_email_goes_only_after_a_yes_on_the_whole_message() {
    let s = set().await;
    *s.person.0.lock().unwrap() = ApprovalAnswer::Deny { reason: Some("too soon".into()) };
    let args = json!({ "reply_to": 1, "body": "Thanks, Bob.\nPlanting tomorrow." });
    let no = s.mail.call(&ctx("ada"), "mail_send", &args).await;
    assert!(!no.ok && no.text.contains("too soon") && s.sent().is_empty());
    assert_eq!(s.mail.drafts().unwrap()[0].status, "rejected");

    *s.person.0.lock().unwrap() = ApprovalAnswer::AllowOnce;
    let yes = s.mail.call(&ctx("ada"), "mail_send", &args).await;
    assert!(yes.ok, "{}", yes.text);
    let asked = s.person.1.lock().unwrap()[1].clone();
    for part in ["From: sam@y.com\n", "<bob@x.com>\n", "Subject: Re: Seeds\n", "\n\nThanks, Bob.\nPlanting tomorrow."] {
        assert!(asked.detail.contains(part), "{}", asked.detail);
    }
    let sent = s.sent();
    assert!(sent.contains("RCPT TO:<bob@x.com>") && sent.contains("In-Reply-To: <seeds@x.com>") && sent.contains("Planting tomorrow."), "{sent}");
    assert_eq!(sent.matches("=====").count(), 1);
}

#[tokio::test]
async fn an_email_is_never_sent_twice() {
    let s = set().await;
    let id = s.draft("once");
    let (a, b) = tokio::join!(s.mail.send_draft(id), s.mail.send_draft(id));
    assert!(a.is_ok() != b.is_ok(), "two yeses, one email");
    assert!(s.mail.send_draft(id).await.unwrap_err().contains("already"));
    assert_eq!(s.sent().matches("=====").count(), 1);

    // It arrived, but the line broke before the server said so.
    let id = s.draft("cut");
    assert!(s.mail.send_draft(id).await.is_err());
    assert_eq!(s.mail.drafts().unwrap()[0].status, "unsure");
    assert!(s.mail.send_draft(id).await.unwrap_err().contains("may have been sent"));
    assert_eq!(s.sent().matches("Subject: cut").count(), 1);

    // The server said no: it surely didn't go, so it may be tried again.
    let id = s.draft("refuse");
    assert!(s.mail.send_draft(id).await.is_err());
    assert_eq!(s.mail.drafts().unwrap()[0].status, "failed");
    assert!(s.mail.reject_draft(id).is_ok() && s.mail.send_draft(id).await.is_err());
}

#[tokio::test]
async fn a_draft_on_its_way_when_catbot_stopped_is_not_sent_again() {
    let s = set().await;
    let id = s.draft("half");
    s.ledger.lock().unwrap().connection().execute("UPDATE email_outbox SET status = 'sending'", []).unwrap();
    let again = EmailBox::new(Arc::clone(&s.ledger), s.keys.clone(), s.person.clone()).unwrap();
    assert!(again.send_draft(id).await.unwrap_err().contains("may have been sent"));
    assert!(s.sent().is_empty());
}

#[tokio::test]
async fn new_mail_is_seen_once_and_old_mail_is_not_new() {
    let s = set().await;
    let first = s.mail.arrived("me", "INBOX", None, "", 5).await.unwrap();
    assert_eq!(first.total, 0);
    std::fs::create_dir(s.tmp.path().join("new")).unwrap();
    std::fs::write(s.tmp.path().join("new/a.eml"), "From: Cy <cy@z.com>\r\nSubject: Rain\r\n\r\nIt rains.\r\n").unwrap();
    let next = s.mail.arrived("me", "INBOX", Some(first.mark), "", 5).await.unwrap();
    assert!(next.total == 1 && next.messages[0].text.contains("It rains.") && next.messages[0].from == "Cy <cy@z.com>" && next.messages[0].subject == "Rain");
    assert_eq!(s.mail.arrived("me", "INBOX", Some(next.mark), "", 5).await.unwrap().total, 0);
}

#[test]
fn rows_from_before_stay_and_nothing_goes_by_itself() {
    let ledger = Arc::new(Mutex::new(SqlLedger::open_in_memory().unwrap()));
    ledger.lock().unwrap().apply_migrations(&email_box::migrations()[..1]).unwrap();
    ledger
        .lock()
        .unwrap()
        .connection()
        .execute_batch(
            "INSERT INTO email_accounts VALUES ('work', 'Work', 'sam@y.com', 'smtp.y.com', 587, 'SOME_PASS', 1, '2026-12-01T00:00:00Z');
             INSERT INTO email_outbox VALUES ('6f1c1f0e-0000-4000-8000-000000000001', 'work', 'ada', 'a@b.c', 'S', 'B', 'approved_queued', '2026-12-01T00:00:00Z', '2026-12-01T00:00:00Z');",
        )
        .unwrap();
    let person = Arc::new(Person(Mutex::new(ApprovalAnswer::AllowOnce), Mutex::default()));
    let mail = EmailBox::new(ledger, Arc::new(MemoryKeys::default()), person).unwrap();
    let old = mail.accounts().unwrap().remove(0);
    assert!(old.bot_ids.is_empty() && old.smtp_security == Security::Starttls && old.imap_host.is_empty());
    assert_eq!(mail.drafts().unwrap()[0].status, "draft");
}
