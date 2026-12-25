# automation-hub

**Job:** two parts, each with its own struct.

`Channels`: group chats of the person and several bots. A message goes to the bots it @names, to all with `@everyone`, or to the lead. They answer one after another; with `burst_mode` a message that names nobody goes to all, a few at once. A bot brings in another with @Name. Chains end at the limits for rooms (6 deep, 12 replies). Each bot keeps one chat of its own for each channel. Each team has a team chat.

`Triggers`: when something happens, a bot does something, in the trigger's own chat. Kinds: `webhook`, `event`, `email`, `app`. Mail and app events come in through `ArrivalsPort`; all mail of one look starts a trigger once.

What comes from outside is fenced as information. A webhook's key is kept as a hash and shown once. An address takes 30 calls a minute and 256 KB. A trigger cannot start itself: events from a trigger's chat start nothing, and a trigger that events start more than 20 times in an hour is paused.

| Contract | |
|---|---|
| Provides `team.channels/v1`, `channel.say/v1` | `Channels` |
| Provides `automation.triggers/v1`, `crew.arrivals/v1` | `Triggers` |
| Provides `bot.tools/v1` | `triggers`, `trigger` |
| Uses | `turn.run/v1`, `job.run/v1`, `crew.*`, the limits of `team.handoffs/v1` |
| Publishes | `channel.message`, `channel.changed`, `trigger.changed` |

The host passes its events to `Triggers::event`, calls `Channels::sync_teams` when bots or teams change, and passes `handoff.back` to `Channels::said_in_seat`.

**Tables:** `team_channels`, `channel_members`, `channel_messages`, `channel_seats`, `automation_triggers`. `scheduled_jobs` is the old list; `take_old_jobs` empties it into `schedules`.

**Remove it:** `schedules` then sends to chats only.
