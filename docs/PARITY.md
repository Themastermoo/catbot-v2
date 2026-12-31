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
| `POST /rpc/v1/turns` `{bot_id, thread_id?, text, attachments?: [asset_id], engine_id?, model?}` | Saves the message and answers at once: `{turn_id, thread_id, message, queued}`. A busy chat queues it. A paired device may add `x-catbot-operation-id`: the same id sent again gets the first answer |
| `GET /rpc/v1/turns` | `{turns: [{turn_id, bot_id, thread_id, state: "running"/"queued", started_at, text, thinking, tools: [...], notices: [text], seq}]}`, so a page opened mid-turn catches up |
| `POST /rpc/v1/turns/{id}/stop` · `/steer` `{text}` | Stop one turn · put words into a running turn (`{steered: bool}`; false means queued) |
| `POST /rpc/v1/threads/{id}/continue` | Goes on after a turn that stopped early |
| `GET /rpc/v1/asks` · `POST /rpc/v1/asks/{id}/answer` | Open questions · body is `ApprovalAnswer`: `{"answer": "allow_once"/"allow_turn"/"always"/"deny"/"choice", reason?, text?}` |

Events on `/stream/v1/events`:

- `turn.started` `{turn_id, thread_id, bot_id, origin}`
- `turn.event` `{turn_id, thread_id, bot_id, seq, event: TurnEvent}`
- `turn.finished` `{turn_id, thread_id, bot_id, ok, stopped_early, error?, message?}`
- `ask.opened` `{ask}` · `ask.closed` `{ask_id, answer}`
- `thread.changed` `{thread_id, bot_id}` · `queue.changed` `{thread_id}`

A page that reads too slowly loses its stream: Catbot ends it. The browser connects again, and the page then reads `GET /rpc/v1/turns` and `/asks`, so the end of a turn is never lost.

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

Messages gain `attachments: [{asset_id, name, mime, bytes}]`, `notices: [text]`, `reactions: [emoji]`, `turn_id`, `stopped_early`, `detail`.

- A message with `role: "note"` is a line that nobody said: a hand-off, a picture that failed. `sender` is `Catbot` or the bot, and `detail` says what it is about: `{handoff_id, thread_id}`, `{picture_id}`. No AI ever reads one.
- `/name request` runs a skill of the bot. The chat keeps the person's own words.
- `POST /rpc/v1/pictures` with a `thread_id` puts `/image …` in that chat at once, and the picture as the bot's message when it is done.
- A bot has `picture` (an asset id, or null for its drawn mark).

### AIs (`routes/engines.rs`)

| Route | Does |
|---|---|
| `GET /rpc/v1/engines/{id}/models?ask=1` | `{models: [{id, label, efforts: []}], from: "program"/"api"/"built-in", error?}`. `ask=1` asks when no list is known, `again=1` always |
| `POST /rpc/v1/engines/{id}/install` · `GET /rpc/v1/engines/{id}/install` | Install with the maker's command · `{state: "idle"/"installing"/"installed"/"failed", line, percent?, error?}` |
| `POST /rpc/v1/engines/{id}/login` · `GET`/`DELETE /rpc/v1/engines/login/{login_id}` · `POST .../code` `{code}` | Sign in (OpenRouter and ChatGPT too): `{login: {login_id, url?, code?, asks_code, status: "waiting_for_browser"/"signed_in"/"failed", error?}}` · how it goes, give up · the page's code or last address |
| `POST /rpc/v1/engines/chatgpt/sign-out` | `{ok, warning?}` |
| `GET /rpc/v1/engines/{id}/latest` | `{ours, listed, behind}` for the programs Catbot downloads |
| `GET /rpc/v1/usage?days=` | `{bots, engines: [{id, name, turns, guessed_turns, prompt_tokens, cached_prompt_tokens, completion_tokens}], limits: [{engine, name, used_percent, resets_at}]}` |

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

### Teams (`routes/teams.rs`)

| Route | Does |
|---|---|
| `GET /rpc/v1/teams` | `{teams: [{team_id, name, chief_bot_id?, color, instructions, sort_order, members}]}`, in the person's order |
| `POST /rpc/v1/teams` `{team_id?, name, chief_bot_id?, color, instructions}` | Make one, last in the list, or change one. A new team's chief joins it; later a chief has to be one of its bots |
| `DELETE /rpc/v1/teams/{id}` | `{ok, team, projects: [name]}`. Its bots stay without a team. Its chat stays as a channel without a `team_id`, or goes when nothing was said in it. It is taken off the projects it had |
| `PUT /rpc/v1/team-order` `{team_ids}` | The order. Teams that are not named come after |
| `POST /rpc/v1/teams/{id}/members` `{bot_id, assigned}` | Move a bot in, or out. The team that it leaves has it as chief no more |

Event `models.changed` `{}`: Ollama has a model that was not known. The lists of AIs and of local models wait 0.7 seconds at most for Ollama.

Only the home door changes teams. Event `teams.changed` `{}` follows each change. A name is one of a kind, 1 to 60 characters, without `/ \ @ #` and without a dot at the start.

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
| `GET/POST /rpc/v1/settings/codex` · `POST /rpc/v1/settings/codex/open` | Current Codex path and source · switch Codex folder for the next turn · open Codex folder (home door only) |
| `GET /rpc/v1/notes/vaults` · `/tree?bank=` · `/note?bank=&path=` · `/file?bank=&path=` · `POST /rpc/v1/notes/open-folder` | Read-only Markdown Browser: vaults, folder tree, note with properties/links/backlinks, in-vault pictures · open vault folder (home door only) |

Changing keys, accounts, connections and installs is for the home door only.

## Added by teamwork and automation

Routes beside those above (`routes/team.rs`):

| Route | Does |
|---|---|
| `POST /rpc/v1/handoffs/{id}/retry` · `GET/PUT /rpc/v1/handoffs/rules` | Run again one that failed or was stopped · limits |
| `POST /rpc/v1/schedules/{id}/stop` · `GET /rpc/v1/schedules/{id}/runs` | Stop its run · its runs |
| `POST /rpc/v1/triggers/{id}/address` · `/run` · `GET .../runs` | New webhook address, shown once (home door only) · run now · its runs |
| `DELETE /rpc/v1/inbox/{id}` | Take news, or a thing to fix, off the list |
| `GET /rpc/v1/bursts` · `POST /rpc/v1/bursts/{id}/run` `{items?}` · `/cancel` · `/retry` | Burst mode |
| `GET /rpc/v1/reviews` · `PUT /rpc/v1/reviews/bots/{bot_id}` `{on}` · `POST /rpc/v1/reviews/{id}/answer` `{good, note?}` | Review check |
| `GET /rpc/v1/chief/changes` · `POST /rpc/v1/chief/changes/{id}/undo` | Team changes, and undo |
| `GET /rpc/v1/team/archived` · `PUT /rpc/v1/team/archived/{bot_id}` `{archived}` | Bots that take no work |

- A schedule's `when`: `{kind: "once", at}`, `{kind: "every", minutes, start?, days?, from?, to?}`, `{kind: "daily", time}`, `{kind: "weekly", time, days}`, `{kind: "cron", expr}`. Days are 1 (Monday) to 7 (Sunday).
- A scheduled message: `{bot_id, thread_id?, text, at, time_zone?}` or `{channel_id, text, at}`.
- Chief settings: `{settings: {watch, brief: {on, time, days}, time_zone}}`.
- A trigger's `kind`: `event` (`on_event_topic`, `payload_contains?`), `webhook`, `email` (`filter: {from?, subject?, folder?}`), `app` (`filter: {app, event}`). `POST` answers `address` for a webhook.
- A task also has `state`, `after`, `thread_id` and `result`. `PATCH` also takes `state: "paused"/"cancelled"`.

More events: `channel.changed`, `trigger.changed`, `job.changed`, `burst.changed`, `review.changed`, `team.changed`, `chief.changed`, `scheduled_message.changed`, `handoff.back`. After a deletion the payload is `{deleted: id}`.
