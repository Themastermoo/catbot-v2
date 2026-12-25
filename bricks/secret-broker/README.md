# secret-broker

**Job:** secrets from 1Password, handed over unseen. A bot names a secret; its value goes into a command or a file on the bot's own computer, and is blanked out of what comes back.

- **Provides:** `secrets.broker/v1`: `Broker::read` and `scrub` for a brick that runs commands (`bot-computers`), and `bot.tools/v1`: `secrets_list` (names and references, never values).
- **Needs:** `sql.pool/v1`, `keys.store/v1` (the service account token is `secrets/1password`), and the 1Password program `op`.
- **Asks:** nothing. The person ticks the bots that may use secrets, and every use is noted.
- **Tables:** `secrets_settings` (bots and vault names), `secrets_uses` (block `secrets`).
- **Remove it:** take its lines out of `assembly.rs`, `tool_wiring.rs` and `routes/tools.rs`. Bots then have no secrets.
