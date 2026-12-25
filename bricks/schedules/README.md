# schedules

**Job:** asks a bot for something at set times, and sends messages that were written for later.

`when` is one of these. Days are 1 (Monday) to 7 (Sunday), or names. Times are in the schedule's `time_zone`.

| kind | Fields |
|---|---|
| `once` | `at`: `2026-11-18T09:00` |
| `every` | `minutes` (5 or more), and if wanted `start`, `days`, `from`, `to` |
| `daily` | `time` |
| `weekly` | `time`, `days` |
| `cron` | `expr`: five parts |

When the clocks change: a set time stays at the same time on the clock. A time that comes twice runs once. A time that does not come runs right after the gap. `every`, and cron with every hour, go by real time.

A time that passed while Catbot was closed or the computer slept runs once when Catbot is back. A message that goes out late says so.

| Contract | |
|---|---|
| Provides `schedules.jobs/v1`, `schedules.messages/v1` | `Schedules` |
| Provides `bot.tools/v1` | `schedules`, `schedule`: a bot's own schedules |
| Uses | `job.run/v1`, `turn.run/v1`, `channel.say/v1` (if there is one), `crew.*` |
| Publishes | `schedule.changed`, `scheduled_message.changed` |

The host calls `tick` every few seconds.

**Tables:** `schedules_jobs`, `schedules_messages`.

**Remove it:** nothing else needs it.
