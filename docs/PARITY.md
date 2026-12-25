# Matching Catbot V1: contracts for this work

V1's behaviour is the reference. This page fixes the seams, so each part can be built alone.

## Rules for every brick

- One brick, one job. It has its own crate, `README.md` (job, contracts, tables, how to remove it) and tests that run without the host.
- Bricks depend on port crates and `sql-ledger`, never on `catbot-server`, `catbot-foundation`, the UI, or another feature brick. The host (`assembly.rs`) connects them.
- One owner for each table. Add a new revision; never edit an applied migration. SQL names start with the brick's name.
- A missing or broken optional brick turns off only its own feature.
- Questions go through `approval.ask/v1` and wait for the person. A broken path is Deny.
- Secrets never reach a bot, a log, an event or the page. Show only the last four characters.
- Tests use stand-ins: no network beyond 127.0.0.1, no real AI, no real browser, no desktop action.
- Stop background work before closing what it uses.

## Shared contracts

`bricks/turn-port`: `turn.run/v1`, `turn.events/v1`, `approval.ask/v1`, `bot.tools/v1`.

- `chat-hub` provides `TurnRunnerPort`. Hand-offs, channels, schedules, triggers and burst call it.
- The `approval-desk` brick provides `ApprovalAskPort`. It keeps open questions and wakes the turn that waits.
- Any brick may provide `ToolProviderPort`. `chat-hub` holds the list and offers the tools on every AI.
- Account programs (Claude Code, Codex, ACP) get the same tools through a loopback MCP door with a key for each turn.

## Routes

JSON. Errors: `{ "error": "words for the person" }`. Existing routes stay until the page stops using them.

### Turns and questions (`routes/chat.rs`)

| Route | Does |
|---|---|
| `POST /rpc/v1/turns` `{bot_id, thread_id?, text, attachments?: [asset_id], engine_id?, model?}` | Saves the message and answers at once: `{turn_id, thread_id, message, queued}`. A busy chat queues it |
| `GET /rpc/v1/turns` | `{turns: [{turn_id, bot_id, thread_id, state: "running"/"queued", started_at, text, thinking, tools: [...]}]}`, so a page opened mid-turn catches up |
| `POST /rpc/v1/turns/{id}/stop` · `/steer` `{text}` | Stop one turn · put words into a running turn (`{steered: bool}`; false means queued) |
| `POST /rpc/v1/threads/{id}/continue` | Goes on after a turn that stopped early |
| `GET /rpc/v1/asks` · `POST /rpc/v1/asks/{id}/answer` | Open questions · body is `ApprovalAnswer`: `{"answer": "allow_once"/"allow_turn"/"always"/"deny"/"choice", reason?, text?}` |

Events on `/stream/v1/events`:

- `turn.started` `{turn_id, thread_id, bot_id, origin}`
- `turn.event` `{turn_id, thread_id, bot_id, seq, event: TurnEvent}`
- `turn.finished` `{turn_id, thread_id, bot_id, ok, stopped_early, error?, message?}`
- `ask.opened` `{ask}` · `ask.closed` `{ask_id, answer}`
- `thread.changed` `{thread_id, bot_id}` · `queue.changed` `{thread_id}`

### Chats (`routes/chat.rs`)

| Route | Does |
|---|---|
| `PATCH /rpc/v1/threads/{id}` `{title?, archived?, main?, folder?}` · `DELETE` | Rename, archive, make Main, put in a folder · delete |
| `POST /rpc/v1/threads/{id}/branch` `{message_id}` | New chat with the words up to that message: `{thread}` |
| `GET /rpc/v1/threads/{id}/context` · `POST /rpc/v1/threads/{id}/compact` | `{used_tokens, limit_tokens, percent, parts}` · summarise the older part |
| `PUT /rpc/v1/threads/{id}/draft` `{text}` | Keeps unsent words on every device |
| `POST /rpc/v1/messages/{id}/react` `{emoji}` | Toggle a reaction |
| `GET /rpc/v1/chats/search?q=` | Search all chats |
| `GET /rpc/v1/threads/{id}/checkpoints` · `.../{checkpoint}/patch` · `POST .../{checkpoint}/undo` · `/redo` | What each turn changed, as a list and a patch; take it back or put it back: `{restored, files, kept}` |
| `POST /rpc/v1/assets/upload` (raw body, `x-file-name`, `content-type`) | `{asset}` for a message's attachments |

Event `thread.compacted` `{thread_id, bot_id, ok, error?}` ends a compact.

Messages gain `attachments: [{asset_id, name, mime, bytes}]`, `notices: [text]`, `reactions: [emoji]`, `turn_id`, `stopped_early`.

### AIs (`routes/engines.rs`)

| Route | Does |
|---|---|
| `GET /rpc/v1/engines/{id}/models?ask=1` | `{models: [{id, label, efforts: []}], from: "program"/"api"/"built-in", error?}` |
| `POST /rpc/v1/engines/{id}/install` · `GET /rpc/v1/engines/{id}/install` | Install with the maker's command · `{state, line, percent?, error?}` |
| `GET /rpc/v1/engines/{id}/latest` | `{ours, listed, behind}` for the programs Catbot downloads |
| `GET /rpc/v1/usage?days=` | `{bots: [...], engines: [...], limits: [{engine, name, used_percent, resets_at}]}` |

### Team and automation (`routes/team.rs`)

| Route | Does |
|---|---|
| `GET /rpc/v1/handoffs` · `POST /rpc/v1/handoffs/{id}/stop` · `/steer` | Hand-offs with state, chat and report |
| `GET/POST /rpc/v1/tasks` · `PATCH/DELETE /rpc/v1/tasks/{id}` | Task board: `{task: {id, title, notes, status: "todo"/"doing"/"done", bot_id?, project_id?}}` |
| `GET /rpc/v1/channels/{id}` · `POST /rpc/v1/channels/{id}/messages` · `PATCH/DELETE` · `POST .../stop` | A channel's words and members · say something · change · stop its bots |
| `GET/POST /rpc/v1/schedules` · `PATCH/DELETE /rpc/v1/schedules/{id}` · `POST .../run` | `{name, bot_id, prompt, when: {kind: "once"/"every"/"daily"/"weekly"/"cron", ...}, time_zone, enabled}`; runs in the schedule's own chat |
| `GET/POST /rpc/v1/scheduled-messages` · `DELETE /{id}` | Written now, sent to a chat at a set time |
| `PATCH/DELETE /rpc/v1/triggers/{id}` · `POST /hooks/{key}` | Change a trigger · webhook in |
| `GET /rpc/v1/inbox` · `POST /rpc/v1/inbox/{id}/read` · `/rpc/v1/inbox/read-all` | `{items: [{id, kind: "question"/"news"/"needs_fixing"/"review", title, body, bot_id?, thread_id?, ask_id?, at, read}]}` |
| `GET/PUT /rpc/v1/chief/settings` · `POST /rpc/v1/chief/brief` | Watch, daily brief and its time · write one now |

Events: `handoff.changed`, `task.changed`, `channel.message`, `schedule.changed`, `inbox.changed`, each with the item.

### Tools (`routes/tools.rs`)

| Route | Does |
|---|---|
| `PATCH/DELETE /rpc/v1/mcp/servers/{id}` · `PUT /rpc/v1/mcp/servers/{id}/bots` `{bot_ids}` | Change a connected app · choose who uses it |
| `PATCH/DELETE /rpc/v1/email/accounts/{id}` · `POST .../test` · `POST /rpc/v1/email/drafts/{id}/send` · `/reject` | Mailbox · send after a yes |
| `GET/POST /rpc/v1/skills` · `PATCH/DELETE /rpc/v1/skills/{id}` | Skills library, with `bot_ids` and `enabled` |
| `GET /rpc/v1/secrets` · `PUT /rpc/v1/secrets/connection` · `PUT /rpc/v1/secrets/bots` | 1Password: names only, never values |
| `GET /rpc/v1/computers` · `POST /rpc/v1/computers/{bot_id}/start` · `/stop` · `/reset` | A computer for each bot |
| `GET/PUT /rpc/v1/pictures/settings` · `POST /rpc/v1/pictures` | Who draws, and draw one |
| `GET/PUT /rpc/v1/comfyui` · `GET/PUT /rpc/v1/blender` | Connection, status and bots |
| `DELETE /rpc/v1/pages/{slug}` | Take a page down |
| `POST /rpc/v1/memory/reindex` · `GET /rpc/v1/memory/note?bank=&path=` | Index the vaults · read one note |

Changing keys, accounts, connections and installs is for the home door only.
