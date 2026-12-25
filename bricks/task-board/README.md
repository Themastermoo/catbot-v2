# task-board

**Job:** work for the person and the bots, in three columns: `todo`, `doing`, `done`.

A task with a bot starts by itself when that bot is free: one at a time for each bot, in a chat of its own. `state` says more than `status`: `waiting`, `ready`, `working`, `asking`, `paused`, `done`, `failed`, `cancelled`. A task in `after` has to be done first, and its result is passed on. A turn without an answer is tried again; the third one fails the task. Stop pauses it.

| Contract | |
|---|---|
| Provides `board.tasks/v1` | `TaskBoard`: `list`, `add`, `update`, `delete` |
| Provides `bot.tools/v1` | `task_list`, `task_add`, and in a task's chat `task_update` |
| Uses | `turn.run/v1`, `crew.*` |
| Publishes | `task.changed` |

The host calls `tick` on a timer and passes on `turn.finished`, so that the person's answer in a task's chat lets it go on.

**Tables:** `task_board_tasks`. The tasks in a project's own files belong to `project-hub`.

**Remove it:** nothing else needs it.
