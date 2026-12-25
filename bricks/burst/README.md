# burst

**Job:** a bot splits a job into parts, runs each in a fresh chat of its own (three at once), and writes one merged result where it was asked.

Two to five parts start by themselves. Six to 25 wait for the person's Run, who can change the list. Cancel stops the parts that run. Retry runs the parts that failed, also after a restart. The chats of merged parts are archived.

This is V1's burst mode. A channel's `burst_mode` is another thing: it lets all members answer at once (`automation-hub`).

| Contract | |
|---|---|
| Provides `burst.jobs/v1` | `Bursts`: `list`, `run`, `cancel`, `retry` |
| Provides `bot.tools/v1` | `burst` |
| Uses | `turn.run/v1`, `crew.*` |
| Publishes | `burst.changed` |

**Tables:** `burst_jobs`.

**Remove it:** nothing else needs it.
