//! Searching and reading a mailbox. Nothing here marks a message read or changes one.

use std::time::Duration;

use futures_util::TryStreamExt;
use mail_parser::MimeHeaders;
use serde_json::Value;
use tokio::net::TcpStream;

use crate::accounts::{Mailbox, Security};
use crate::wire::{Wire, is_loopback, tls};

pub(crate) const CONNECT_TIME: Duration = Duration::from_secs(20);
const OP_TIME: Duration = Duration::from_secs(45);
/// The most of a message's text a bot gets at once.
const MOST_TEXT: usize = 20_000;

type Session = async_imap::Session<Wire>;

fn imap_error(e: impl std::fmt::Display) -> String {
    let said = e.to_string();
    if said.contains("AUTHENTICATIONFAILED") || said.to_lowercase().contains("invalid credentials") || said.to_lowercase().contains("login failed") {
        "the mail server didn't accept the address and password (Gmail, iCloud and Yahoo need an app password)".into()
    } else {
        format!("the mail server said: {said}")
    }
}

/// Signs in to the mailbox's IMAP server.
pub(crate) async fn open(m: &Mailbox) -> Result<Session, String> {
    let host = m.imap_host.trim();
    if host.is_empty() {
        return Err("this mailbox has no incoming (IMAP) server set: add it in Settings, Email".into());
    }
    if m.imap_security == Security::Plain && !is_loopback(host) {
        return Err("Catbot only reaches a mail server without TLS on this computer itself".into());
    }
    let work = async {
        let stream = TcpStream::connect((host, m.imap_port)).await.map_err(|e| format!("couldn't reach {host}:{}: {e}", m.imap_port))?;
        let wire = match m.imap_security {
            Security::Tls => tls(stream, host).await?,
            Security::Plain => Wire::Plain(stream),
            Security::Starttls => {
                let mut client = async_imap::Client::new(Wire::Plain(stream));
                client.read_response().await.map_err(imap_error)?;
                client.run_command_and_check_ok("STARTTLS", None).await.map_err(imap_error)?;
                let Wire::Plain(stream) = client.into_inner() else { unreachable!("plain until now") };
                tls(stream, host).await?
            }
        };
        let mut client = async_imap::Client::new(wire);
        if m.imap_security != Security::Starttls {
            client.read_response().await.map_err(imap_error)?;
        }
        client.login(&m.login, &m.password).await.map_err(|(e, _)| imap_error(e))
    };
    tokio::time::timeout(CONNECT_TIME, work).await.map_err(|_| format!("{host} took too long to answer"))?
}

/// Turns the bot's search words into an IMAP search: words, and `from:`, `to:`, `subject:`,
/// `since:`/`before:` (YYYY-MM-DD) and `unread`. Rejects CR/LF/NUL to prevent IMAP injection.
pub(crate) fn criteria(query: &str) -> Result<String, String> {
    if query.chars().any(|c| matches!(c, '\r' | '\n' | '\0')) {
        return Err("the search query cannot contain newlines or control characters".into());
    }
    let mut parts: Vec<String> = Vec::new();
    let quote = |s: &str| {
        let safe: String = s.chars().filter(|c| !c.is_control()).collect();
        format!("\"{}\"", safe.replace('\\', "\\\\").replace('"', "\\\""))
    };
    let date = |s: &str| {
        chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d").map(|d| d.format("%-d-%b-%Y").to_string()).map_err(|_| format!("{s} isn't a date like 2026-11-16"))
    };
    // Words, keeping "quoted phrases" whole.
    let mut words = Vec::new();
    let mut current = String::new();
    let mut quoted = false;
    for c in query.chars() {
        match c {
            '"' => quoted = !quoted,
            c if c.is_whitespace() && !quoted => {
                if !current.is_empty() {
                    words.push(std::mem::take(&mut current));
                }
            }
            c => current.push(c),
        }
    }
    if !current.is_empty() {
        words.push(current);
    }
    for word in words {
        let (key, value) = word.split_once(':').filter(|(k, v)| !v.is_empty() && ["from", "to", "subject", "since", "before"].contains(&k.to_lowercase().as_str())).unwrap_or(("", &word));
        parts.push(match key.to_lowercase().as_str() {
            "from" => format!("FROM {}", quote(value)),
            "to" => format!("TO {}", quote(value)),
            "subject" => format!("SUBJECT {}", quote(value)),
            "since" => format!("SINCE {}", date(value)?),
            "before" => format!("BEFORE {}", date(value)?),
            _ if word.eq_ignore_ascii_case("unread") => "UNSEEN".to_string(),
            _ => format!("TEXT {}", quote(&word)),
        });
    }
    Ok(if parts.is_empty() { "ALL".into() } else { parts.join(" ") })
}

pub(crate) fn folder_of(args: &Value) -> Result<String, String> {
    let folder = args["folder"].as_str().map(str::trim).filter(|f| !f.is_empty()).unwrap_or("INBOX");
    if folder.chars().any(|c| c.is_control()) {
        return Err("folder name cannot contain control characters".into());
    }
    Ok(folder.to_string())
}

/// A message's headers in one line for a list.
fn line(uid: u32, header: &[u8], unread: bool) -> String {
    let parsed = mail_parser::MessageParser::default().parse(header);
    let (from, subject, date) = match &parsed {
        Some(m) => (
            m.from().and_then(|a| a.first()).map(|a| match (a.name(), a.address()) {
                (Some(name), Some(address)) => format!("{name} <{address}>"),
                (_, Some(address)) => address.to_string(),
                (Some(name), None) => name.to_string(),
                _ => String::new(),
            }),
            m.subject().map(str::to_string),
            m.date().map(|d| d.to_rfc3339()),
        ),
        None => (None, None, None),
    };
    format!(
        "id {uid} · {} · from {} · “{}”{}",
        date.unwrap_or_else(|| "no date".into()),
        from.unwrap_or_else(|| "unknown".into()),
        subject.unwrap_or_else(|| "(no subject)".into()),
        if unread { " · unread" } else { "" }
    )
}

pub(crate) async fn search(m: &Mailbox, args: &Value) -> Result<String, String> {
    let folder = folder_of(args)?;
    let query = criteria(args["query"].as_str().unwrap_or_default())?;
    let limit = args["limit"].as_u64().unwrap_or(20).clamp(1, 50) as usize;
    let mut session = open(m).await?;
    let work = async {
        session.examine(&folder).await.map_err(|e| format!("couldn't open the folder {folder}: {}", imap_error(e)))?;
        let mut uids: Vec<u32> = session.uid_search(&query).await.map_err(imap_error)?.into_iter().collect();
        uids.sort_unstable_by_key(|uid| std::cmp::Reverse(*uid));
        let total = uids.len();
        uids.truncate(limit);
        let mut lines = Vec::new();
        if !uids.is_empty() {
            let set = uids.iter().map(u32::to_string).collect::<Vec<_>>().join(",");
            let fetched: Vec<_> = session.uid_fetch(&set, "(UID FLAGS BODY.PEEK[HEADER])").await.map_err(imap_error)?.try_collect().await.map_err(imap_error)?;
            let mut rows: Vec<(u32, String)> = fetched
                .iter()
                .filter_map(|f| {
                    let uid = f.uid?;
                    let unread = !f.flags().any(|flag| matches!(flag, async_imap::types::Flag::Seen));
                    Some((uid, line(uid, f.header().unwrap_or_default(), unread)))
                })
                .collect();
            rows.sort_unstable_by_key(|row| std::cmp::Reverse(row.0));
            lines = rows.into_iter().map(|(_, l)| l).collect();
        }
        let _ = session.logout().await;
        Ok::<_, String>((lines, total))
    };
    let (lines, total) = tokio::time::timeout(OP_TIME, work).await.map_err(|_| "the mail server took too long to answer".to_string())??;
    if lines.is_empty() {
        return Ok(format!("Nothing in {folder} matches."));
    }
    let more = if total > lines.len() { format!("\n({total} match in all; these are the newest {}.)", lines.len()) } else { String::new() };
    Ok(format!("In {folder}, newest first:\n{}{more}", lines.join("\n")))
}

pub(crate) async fn read(m: &Mailbox, args: &Value) -> Result<String, String> {
    let folder = folder_of(args)?;
    let uid = args["id"].as_u64().or_else(|| args["id"].as_str().and_then(|s| s.trim().parse().ok())).ok_or("which message? give its id from mail_search")?;
    let mut session = open(m).await?;
    let work = async {
        session.examine(&folder).await.map_err(|e| format!("couldn't open the folder {folder}: {}", imap_error(e)))?;
        let fetched: Vec<_> = session.uid_fetch(uid.to_string(), "(UID BODY.PEEK[])").await.map_err(imap_error)?.try_collect().await.map_err(imap_error)?;
        let _ = session.logout().await;
        let raw = fetched.iter().find_map(|f| f.body()).ok_or_else(|| format!("there's no message {uid} in {folder}"))?;
        Ok::<_, String>(render(uid as u32, raw))
    };
    tokio::time::timeout(OP_TIME, work).await.map_err(|_| "the mail server took too long to answer".to_string())?
}

/// A message that came in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Letter {
    pub from: String,
    pub subject: String,
    /// The whole of it as text, or its start. It comes from outside: fence it before a bot reads it.
    pub text: String,
}

/// What a look at a folder found.
pub struct Arrived {
    /// Where the folder stands: give it back as `last` the next time.
    pub mark: (u32, u32),
    /// The new messages that match, newest last.
    pub messages: Vec<Letter>,
    /// How many matched in all.
    pub total: usize,
}

/// What came into a folder since the last look (for "when an email arrives"): the
/// folder's UID validity and the newest UID now, and up to `most` of the new messages that
/// match `query` (as mail_search reads it), newest last, shortened. With no last look, it only
/// notes where things stand: mail already there doesn't count as arriving. Nothing is marked
/// read.
pub(crate) async fn arrived(m: &Mailbox, folder: &str, last: Option<(u32, u32)>, query: &str, most: usize) -> Result<Arrived, String> {
    if folder.chars().any(|c| c.is_control()) {
        return Err("folder name cannot contain control characters".into());
    }
    let wanted = criteria(query)?;
    let mut session = open(m).await?;
    let work = async {
        let opened = session.examine(folder).await.map_err(|e| format!("couldn't open the folder {folder}: {}", imap_error(e)))?;
        let validity = opened.uid_validity.unwrap_or(0);
        let newest = opened.uid_next.unwrap_or(1).saturating_sub(1);
        // First look, or the folder was rebuilt: start from here.
        let Some((_, last_uid)) = last.filter(|(v, _)| *v == validity) else {
            let _ = session.logout().await;
            return Ok(Arrived { mark: (validity, newest), messages: vec![], total: 0 });
        };
        if newest <= last_uid {
            let _ = session.logout().await;
            return Ok(Arrived { mark: (validity, last_uid), messages: vec![], total: 0 });
        }
        let search = format!("UID {}:* {wanted}", last_uid + 1);
        // "n:*" can include the newest message even when it's older than n: only newer ones count.
        let mut uids: Vec<u32> = session.uid_search(&search).await.map_err(imap_error)?.into_iter().filter(|u| *u > last_uid).collect();
        uids.sort_unstable();
        let total = uids.len();
        let shown: Vec<u32> = uids.iter().rev().take(most).rev().copied().collect();
        let mut out = Vec::new();
        if !shown.is_empty() {
            let set = shown.iter().map(u32::to_string).collect::<Vec<_>>().join(",");
            let fetched: Vec<_> = session.uid_fetch(&set, "(UID BODY.PEEK[])").await.map_err(imap_error)?.try_collect().await.map_err(imap_error)?;
            let mut rows: Vec<(u32, Letter)> = fetched
                .iter()
                .filter_map(|f| {
                    let uid = f.uid?;
                    let raw = f.body()?;
                    let mut text = render(uid, raw);
                    if text.chars().count() > 3000 {
                        text = text.chars().take(3000).collect::<String>() + "\n(…cut short; mail_read has it all)";
                    }
                    let read = mail_parser::MessageParser::default().parse(raw);
                    let from = read.as_ref().map(|m| people(m.from())).unwrap_or_default();
                    let subject = read.as_ref().and_then(|m| m.subject()).unwrap_or_default().to_string();
                    Some((uid, Letter { from, subject, text }))
                })
                .collect();
            rows.sort_unstable_by_key(|r| r.0);
            out = rows.into_iter().map(|r| r.1).collect();
        }
        let _ = session.logout().await;
        Ok::<_, String>(Arrived { mark: (validity, newest.max(uids.last().copied().unwrap_or(0))), messages: out, total })
    };
    tokio::time::timeout(OP_TIME, work).await.map_err(|_| "the mail server took too long to answer".to_string())?
}

/// Names and addresses, as a line.
fn people(list: Option<&mail_parser::Address>) -> String {
    list.map(|a| {
        a.iter()
            .map(|p| match (p.name(), p.address()) {
                (Some(n), Some(a)) => format!("{n} <{a}>"),
                (_, Some(a)) => a.to_string(),
                (Some(n), None) => n.to_string(),
                _ => String::new(),
            })
            .collect::<Vec<_>>()
            .join(", ")
    })
    .unwrap_or_default()
}

/// A whole message, as a bot reads it.
pub(crate) fn render(uid: u32, raw: &[u8]) -> String {
    let Some(m) = mail_parser::MessageParser::default().parse(raw) else { return format!("Message {uid} couldn't be read.") };
    let mut text = format!("Message {uid}\nFrom: {}\nTo: {}\n", people(m.from()), people(m.to()));
    let cc = people(m.cc());
    if !cc.is_empty() {
        text.push_str(&format!("Cc: {cc}\n"));
    }
    text.push_str(&format!(
        "Date: {}\nSubject: {}\n",
        m.date().map(|d| d.to_rfc3339()).unwrap_or_default(),
        m.subject().unwrap_or("(no subject)")
    ));
    let names: Vec<String> = m.attachments().filter_map(|a| a.attachment_name().map(str::to_string)).collect();
    if !names.is_empty() {
        text.push_str(&format!("Attachments: {}\n", names.join(", ")));
    }
    let body = m.body_text(0).map(|b| b.to_string()).unwrap_or_default();
    let body: String = body.chars().take(MOST_TEXT).collect();
    text.push('\n');
    text.push_str(body.trim());
    if body.chars().count() >= MOST_TEXT {
        text.push_str("\n(…cut short)");
    }
    text
}

pub(crate) async fn folders(m: &Mailbox) -> Result<String, String> {
    let mut session = open(m).await?;
    let work = async {
        let names: Vec<String> = session.list(Some(""), Some("*")).await.map_err(imap_error)?.map_ok(|n| n.name().to_string()).try_collect().await.map_err(imap_error)?;
        let _ = session.logout().await;
        Ok::<_, String>(format!("Folders: {}", names.join(", ")))
    };
    tokio::time::timeout(OP_TIME, work).await.map_err(|_| "the mail server took too long to answer".to_string())?
}

/// What a reply needs from the message it answers: its sender, subject and ids.
pub(crate) async fn original(m: &Mailbox, folder: &str, uid: u64) -> Result<(String, String, String, String), String> {
    let mut session = open(m).await?;
    let work = async {
        session.examine(folder).await.map_err(|e| format!("couldn't open the folder {folder}: {}", imap_error(e)))?;
        let fetched: Vec<_> = session.uid_fetch(uid.to_string(), "(UID BODY.PEEK[HEADER])").await.map_err(imap_error)?.try_collect().await.map_err(imap_error)?;
        let _ = session.logout().await;
        Ok::<_, String>(fetched)
    };
    let fetched = tokio::time::timeout(OP_TIME, work).await.map_err(|_| "the mail server took too long to answer".to_string())??;
    let header = fetched.iter().find_map(|f| f.header()).ok_or_else(|| format!("there's no message {uid} in {folder}"))?;
    let parsed = mail_parser::MessageParser::default().parse(header).ok_or("the message to reply to couldn't be read")?;
    let sender = parsed
        .reply_to()
        .or(parsed.from())
        .and_then(|a| a.first())
        .and_then(|a| a.address().map(|address| match a.name() {
            Some(name) => format!("{name} <{address}>"),
            None => address.to_string(),
        }))
        .unwrap_or_default();
    let id = parsed.message_id().map(|i| format!("<{i}>")).unwrap_or_default();
    let mut references: Vec<String> = parsed.references().as_text_list().map(|l| l.iter().map(|r| format!("<{r}>")).collect()).unwrap_or_default();
    if !id.is_empty() {
        references.push(id.clone());
    }
    Ok((sender, parsed.subject().unwrap_or_default().to_string(), id, references.join(" ")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn search_words_become_imap_criteria() {
        assert_eq!(criteria("").unwrap(), "ALL");
        assert_eq!(criteria("from:bob@x.com unread invoice").unwrap(), "FROM \"bob@x.com\" UNSEEN TEXT \"invoice\"");
        assert_eq!(criteria("subject:\"garden plan\" since:2026-11-02").unwrap(), "SUBJECT \"garden plan\" SINCE 2-Nov-2026");
        assert!(criteria("before:yesterday").is_err());
        assert!(criteria("from:a@b.com\r\nLOGOUT").is_err(), "CRLF injection must be rejected");
        assert!(folder_of(&json!({ "folder": "INBOX\r\nLOGOUT" })).is_err());
    }

    #[test]
    fn a_message_reads_as_text() {
        let raw = b"From: Bob <bob@x.com>\r\nTo: Sam <sam@y.com>\r\nSubject: Seeds\r\nDate: Mon, 16 Nov 2026 09:00:00 -0600\r\n\r\nThe seeds came.\r\n";
        let said = render(7, raw);
        assert!(said.starts_with("Message 7\nFrom: Bob <bob@x.com>\nTo: Sam <sam@y.com>"), "{said}");
        assert!(said.contains("Subject: Seeds") && said.ends_with("The seeds came."), "{said}");
        assert!(line(7, raw, true).contains("from Bob <bob@x.com> · “Seeds” · unread"));
    }
}
