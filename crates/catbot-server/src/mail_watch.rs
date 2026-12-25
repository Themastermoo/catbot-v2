//! Looks in the mailboxes for the triggers that wait for mail. It joins `email-box` to the triggers
//! of `automation-hub`; neither knows the other.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use automation_hub::{TriggerKind, Triggers};
use crew_port::{ArrivalsPort, ArrivedMail, News, NewsKind, NewsPort};
use email_box::EmailBox;
use sql_ledger::SqlLedger;

/// As often as V1 looked.
pub const EVERY: Duration = Duration::from_secs(5 * 60);
/// The most messages taken from one folder in one look.
const MOST: usize = 50;
/// Where each folder stood at the last look: account and folder, to UID validity and newest UID.
const MARKS: &str = "mail.marks";

pub struct MailWatch {
    pub mail: Arc<EmailBox>,
    pub triggers: Triggers,
    pub news: Option<Arc<dyn NewsPort>>,
    pub ledger: Arc<Mutex<SqlLedger>>,
    /// Looks in a row that failed, for each mailbox.
    pub failed: Mutex<HashMap<String, u32>>,
}

impl MailWatch {
    /// One look in each folder that a trigger waits on. The first look at a folder only notes where
    /// it stands. Answers how many triggers started.
    pub async fn look(&self) -> usize {
        let waiting = self.triggers.list().into_iter().filter(|t| t.enabled && t.kind == TriggerKind::Email);
        let folders: BTreeSet<String> =
            waiting.map(|t| t.filter["folder"].as_str().map(str::trim).filter(|f| !f.is_empty()).unwrap_or("INBOX").to_string()).collect();
        let before = self.marks();
        // Only what is watched now is kept: a trigger made next month starts from then.
        let mut now = BTreeMap::new();
        let mut arrived = Vec::new();
        for account in self.mail.accounts().unwrap_or_default().into_iter().filter(|a| a.enabled && !a.imap_host.is_empty()) {
            for folder in &folders {
                let key = format!("{}\n{folder}", account.account_id);
                match self.mail.arrived(&account.account_id, folder, before.get(&key).copied(), "", MOST).await {
                    Ok(found) => {
                        now.insert(key.clone(), found.mark);
                        self.well(&key);
                        arrived.extend(found.messages.into_iter().map(|m| ArrivedMail {
                            folder: folder.clone(),
                            from: m.from,
                            subject: m.subject,
                            text: m.text,
                            allowed_bots: account.bot_ids.clone(),
                        }));
                    }
                    Err(why) => {
                        now.extend(before.get(&key).map(|mark| (key.clone(), *mark)));
                        self.trouble(&key, &account.from_address, folder, &why);
                    }
                }
            }
        }
        if now != before {
            let text = serde_json::to_string(&now).unwrap_or_default();
            if self.ledger.lock().unwrap().set_setting(MARKS, &text).is_err() {
                // Not noted, so the next look finds the same mail. Better late than twice.
                return 0;
            }
        }
        if arrived.is_empty() { 0 } else { self.triggers.mail_arrived(&arrived) }
    }

    fn marks(&self) -> BTreeMap<String, (u32, u32)> {
        let kept = self.ledger.lock().unwrap().get_setting(MARKS).ok().flatten();
        kept.and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_default()
    }

    /// One look that fails may be a hiccup. The second is worth the person's time, once.
    fn trouble(&self, key: &str, address: &str, folder: &str, why: &str) {
        let times = {
            let mut failed = self.failed.lock().unwrap();
            let times = failed.entry(key.into()).or_default();
            *times += 1;
            *times
        };
        if let Some(news) = self.news.as_ref().filter(|_| times == 2) {
            news.tell(News {
                kind: NewsKind::NeedsFixing,
                title: format!("Catbot can't look in {address}"),
                body: format!("A trigger waits for mail in {folder}, but the mailbox didn't answer: {why}. Look at it in the email settings."),
                bot_id: None,
                thread_id: None,
                key: Some(format!("mail:{key}")),
            });
        }
    }

    fn well(&self, key: &str) {
        if self.failed.lock().unwrap().remove(key).is_some_and(|times| times > 1)
            && let Some(news) = &self.news
        {
            news.settle(&format!("mail:{key}"));
        }
    }
}
