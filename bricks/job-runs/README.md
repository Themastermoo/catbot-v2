# job-runs

**Job:** runs a saved job in a chat of its own. Schedules, triggers and the Chief's brief use it.

One run of a job works at a time. One more may wait for it, for two hours at most. A third is skipped. A run that a restart cut off is marked failed. How a run ended goes to the Inbox, one item for each job.

| Contract | |
|---|---|
| Provides `job.run/v1` | `JobRunPort` |
| Uses | `turn.run/v1`, `crew.*` |
| Publishes | `job.changed` `{kind, job_id, run}` |

**Tables:** `job_runs_chats`, `job_runs_log` (the last 500 runs).

**Remove it:** remove `schedules`, `chief` and the triggers of `automation-hub` first.
