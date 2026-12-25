# app-connectors

**Job:** published pages. Bots write them; Catbot serves them at `/pages/{slug}`.

- **Provides:** `apps.pages/v1`, and `bot.tools/v1` through `PageTools`: `page_publish`, `page_list`, `page_take_down`.
- **Needs:** `sql.pool/v1`, `approval.ask/v1`.
- **Asks:** publishing, changing and taking down. A bot can touch only its own pages.
- **Shut in:** serve a page with `PAGE_HEADERS`. It gets an origin of its own and can load and call nothing, so it reaches neither Catbot's routes nor a visitor's key.
- **Tables:** `published_pages` (block `apps`). Revision 1 also makes `mcp_servers`, `email_accounts` and `email_outbox`; `mcp-client` and `email-box` own those now.
- **Remove it:** take its lines out of `assembly.rs` and `routes/tools.rs`. The pages stay in the database.
