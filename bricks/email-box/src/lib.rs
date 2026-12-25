//! Mailboxes for the bots a person chooses (`apps.email/v2`).
//!
//! Bots search and read freely; sending always asks. The password stays in the key store and
//! never goes to a bot or back to the page. What a mail says is untrusted, so bots get it fenced.

mod accounts;
mod imap;
mod outbox;
mod provider;
mod smtp;
mod wire;

pub use accounts::{Account, AccountChange, Security, guess, migrations};
pub use imap::{Arrived, Letter};
pub use outbox::{Draft, NewDraft};
pub use provider::EmailBox;

pub const CONTRACT: &str = "apps.email/v2";
