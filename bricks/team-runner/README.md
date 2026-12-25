# team-runner

**Job:** runs the hand-offs between bots.

- Each bot has a queue. It works on `per_bot` hand-offs at once (2); the rest wait. A hand-off that waits for hand-offs of its own holds no place, and takes one again when it goes on.
- A hand-off runs in a chat of its own. The chat it was asked in gets one line.
- The report goes back to the bot that asked, in the chat it asked in, when everything it asked for in that turn is in. The bot goes on with it.
- States: `queued`, `running`, `waiting_for_yes`, `done`, `failed`, `stopped`.
- Limits: depth, number for one message, no work for a bot that waits up the chain, nothing asked twice.
- After a restart, work that was cut off is `failed`, can run again, and is in the Inbox. Queued work goes on. Reports that did not get back are sent.

| Contract | |
|---|---|
| Provides `team.run/v1` | `TeamRunner`: `pump`, `stop`, `steer`, `retry`, `recover` |
| Provides `bot.tools/v1` | `delegate`, `consult`, `handoffs`, `report` |
| Uses | `team.handoffs/v1`, `turn.run/v1`, `crew.*` |
| Publishes | `handoff.changed`, `handoff.back` (what the bot that asked said when a report came back) |

The host passes on `ask.opened` and `ask.closed`, and calls `pump` on a timer.

**Tables:** none. The records belong to `agent-team`.

**Remove it:** hand-offs then stay queued. Nothing else changes.
