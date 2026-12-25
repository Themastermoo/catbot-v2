# chief

**Job:** the Chief of Staff, one bot that looks after the team.

- **Team changes:** make, change, move, archive or bring back a bot. Each waits for the person's yes. The question has choices, so no "Always allow" answers it. The Chief cannot raise an approval level or touch its own. If the bot changed while the question was open, nothing is done. Every change is kept and can be undone.
- **Watch:** every 30 minutes, if a bot's turn failed or a question has waited for 30 minutes, the Chief hears of it in its main chat. Its own failures do not wake it.
- **Daily brief:** at a set time on set days, in the person's time zone, from facts that Catbot gathered. A computer that slept gets it later that day. A new Catbot begins with the next day's.

| Contract | |
|---|---|
| Provides `chief.staff/v1` | `Chief`: `settings`, `brief`, `changes`, `undo`, `note` |
| Provides `bot.tools/v1` | `team_overview`, `propose_team_change`, for the Chief only |
| Uses `chief.team-admin/v1` | `TeamAdminPort`: the host joins it to the brick that keeps the bots |
| Uses | `approval.ask/v1`, `job.run/v1`, `crew.*` |
| Publishes | `team.changed`, `chief.changed` |

The host calls `tick` every minute or so, and passes on `turn.finished`, `ask.opened` and `ask.closed`.

**Tables:** `chief_state`, `chief_log` (14 days), `chief_changes`.

**Remove it:** nothing else needs it.
