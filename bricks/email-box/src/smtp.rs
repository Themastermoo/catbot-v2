//! Sending one approved email.

use lettre::AsyncTransport;
use lettre::message::{Mailbox as Person, Message};

use crate::accounts::{Mailbox, Security};
use crate::imap::CONNECT_TIME;
use crate::outbox::{Draft, split};
use crate::wire::is_loopback;

type Smtp = lettre::AsyncSmtpTransport<lettre::Tokio1Executor>;

/// Why an email didn't go, and whether it surely didn't.
pub(crate) struct NotSent {
    pub why: String,
    pub surely: bool,
}

impl From<String> for NotSent {
    fn from(why: String) -> Self {
        Self { why, surely: true }
    }
}

fn transport(m: &Mailbox) -> Result<Smtp, String> {
    let host = m.smtp_host.trim();
    let builder = match m.smtp_security {
        Security::Tls => Smtp::relay(host).map_err(|e| e.to_string())?,
        Security::Starttls => Smtp::starttls_relay(host).map_err(|e| e.to_string())?,
        Security::Plain if is_loopback(host) => Smtp::builder_dangerous(host),
        Security::Plain => return Err("Catbot only sends without TLS on this computer itself".into()),
    };
    let sign_in = lettre::transport::smtp::authentication::Credentials::new(m.login.clone(), m.password.clone());
    Ok(builder.port(m.smtp_port).credentials(sign_in).timeout(Some(CONNECT_TIME)).build())
}

fn in_words(e: &lettre::transport::smtp::Error) -> String {
    let said = e.to_string();
    if said.contains("535") || said.to_lowercase().contains("authentication") {
        "the outgoing server didn't accept the address and password (Gmail, iCloud and Yahoo need an app password)".into()
    } else {
        format!("the outgoing server said: {said}")
    }
}

/// Signs in to the outgoing server without sending anything.
pub(crate) async fn check(m: &Mailbox) -> Result<(), String> {
    match transport(m)?.test_connection().await {
        Ok(true) => Ok(()),
        Ok(false) => Err("the outgoing server isn't ready".into()),
        Err(e) => Err(in_words(&e)),
    }
}

fn message(m: &Mailbox, d: &Draft) -> Result<Message, String> {
    let person = |a: &str| a.parse::<Person>().map_err(|_| format!("“{a}” isn't an email address"));
    let from = person(&m.address)?;
    // The draft's own id: a mail server that gets it twice can tell it's the same message.
    let id = format!("<{}@{}>", d.draft_id, from.email.domain());
    let mut message = Message::builder().from(from).subject(&d.subject).message_id(Some(id));
    for to in split(&d.to_address) {
        message = message.to(person(&to)?);
    }
    for cc in split(&d.cc_address) {
        message = message.cc(person(&cc)?);
    }
    if !d.in_reply_to.is_empty() {
        message = message.in_reply_to(d.in_reply_to.clone());
    }
    if !d.reply_refs.is_empty() {
        message = message.references(d.reply_refs.clone());
    }
    message.body(d.body.clone()).map_err(|e| e.to_string())
}

pub(crate) async fn send(m: &Mailbox, d: &Draft) -> Result<(), NotSent> {
    let email = message(m, d)?;
    // Signing in first tells the harmless failures (no network, a wrong password) from one that
    // comes when the message may already have arrived.
    check(m).await?;
    transport(m)?.send(email).await.map(|_| ()).map_err(|e| NotSent {
        why: in_words(&e),
        // The server's own no means it didn't take the message; a broken connection says nothing.
        surely: e.is_permanent() || e.is_transient(),
    })
}
