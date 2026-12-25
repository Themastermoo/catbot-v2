# composio-client

**Job:** apps connected through Composio (Gmail, Outlook, Calendar, Slack, GitHub and more), with the person's own project key. Composio keeps the apps' sign-ins.

- **Provides:** `apps.composio/v1`, and `bot.tools/v1` through `ComposioApps`: `app_tools_find`, `app_tool_inputs`, `app_tool_run`.
- **Needs:** `sql.pool/v1`, `keys.store/v1` (the key is `composio/key`), `approval.ask/v1`.
- **Asks:** a tool runs at once only when Composio tags it as reading, or its name starts with a reading word (GET, LIST, FETCH and so on) and nothing tags it as destructive. Any other asks, with every input and the account.
- **Tables:** `composio_account`, `composio_apps` (block `composio`).
- **Remove it:** take its lines out of `assembly.rs` and `routes/tools.rs`. The apps stay connected at Composio until they are disconnected there.
