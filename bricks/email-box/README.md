# email-box

**Job:** the person's mailboxes, for the bots they choose. Search and read over IMAP, send over SMTP after a yes.

- **Provides:** `apps.email/v2`, and `bot.tools/v1` through `EmailBox`: `mail_search`, `mail_read`, `mail_folders`, `mail_send`.
- **Needs:** `sql.pool/v1`, `keys.store/v1` (`email/<account>/password`), `approval.ask/v1`.
- **Asks:** reading never asks and marks nothing as read. Every email asks, and the card shows the whole message. The question's kind names that one draft (`email.send:<draft>`), so "Always" can't cover the next email.
- **Never sent twice:** a draft is claimed in the database before it goes. When the connection breaks after the message may have arrived, or Catbot stops while sending, the draft becomes `unsure` and is not sent again.
- **Drafts:** `draft`, `sending`, `sent`, `failed` (surely not sent; may be tried again), `unsure`, `rejected`.
- **The wire:** TLS, or STARTTLS. Without either only on this computer (a bridge such as Proton Mail Bridge).
- **Tables:** `email_accounts`, `email_outbox` (block `email`). `app-connectors` made them first; revision 1 makes the same ones on a new database and revision 2 adds to them. Drafts marked `approved_queued` were never sent, so they are drafts again.
- **Remove it:** take its lines out of `assembly.rs` and `routes/tools.rs`. The rows and passwords stay.
