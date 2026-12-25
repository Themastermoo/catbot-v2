# mcp-client

**Job:** connected apps over MCP. Runs an app's command or reaches its link, lists its tools and calls them for the bots chosen for it.

- **Provides:** `apps.mcp/v2`, and `bot.tools/v1` through `McpApps`.
- **Needs:** `sql.pool/v1`, `keys.store/v1`, `approval.ask/v1`.
- **Asks:** a tool its server marks `readOnlyHint` runs at once. Any other call asks, with the app, the tool and every argument. "Always" covers that one tool of that one app (`app.call:<app>:<tool>`).
- **Keys:** header and variable values are in the key store (`mcp/<app>/header/<name>`, `mcp/<app>/env/<name>`). A page sees four characters. A key is never sent to another server, by a redirect or after the link changes.
- **A command's environment:** a short list (PATH, HOME, the desktop's names) and the variables given for the app. Catbot's own keys are not passed on.
- **After a crash:** the app is started again. A call that writes is not repeated, because it may have been done.
- **Tables:** `mcp_servers` (block `mcp`). `app-connectors` made this table first; revision 1 here makes the same one on a new database, and revision 2 adds to it. Old rows stay, with no bots chosen.
- **Remove it:** take its lines out of `assembly.rs` and `routes/tools.rs`. The rows and keys stay.
