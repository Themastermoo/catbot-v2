# engine-codex

**Job:** `engine.turn/v1` on Codex's app-server.

- `CodexDriver::new`: Codex's own sign-in (`codex`). `CodexDriver::on_plan`: a ChatGPT plan that Catbot signs in to
  itself (`chatgpt`), through [`Plan`].
- The bots' chats are in `<catbot>/codex`. The person's `auth.json` is linked in, so one sign-in serves both.
- "Ask" runs Codex read-only, so every change asks. "Accept edits" lets it write in the bot's folders and asks for
  commands. Questions go to `approval.ask/v1` with the whole command or change.
- Threads resume; a lost one starts again with the chat so far. `turn/steer` puts words in.
- `account`, `models`, `sign_in`, `compact`: Codex outside a turn.
- `Plan`: OAuth with PKCE, back to a one-time listener on 127.0.0.1. Its tokens are in a file only this user can read.
  `snapshot()` is what a page may know.

Known gap: Codex has no "read but never write" folder. A read-only folder is left out of its writable ones, which holds
except at full access.

Tables: none. Remove it from `engine-hub`, then delete the folder.
