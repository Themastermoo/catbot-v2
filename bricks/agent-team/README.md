# agent-team

**Job:** keeps what teamwork writes down: hand-offs and their queue, the shared blackboard, room plans, side questions and the hand-off limits. It runs nothing; `team-runner` does.

| Contract | What |
|---|---|
| `team.envelope/v1` | `TeamBusPort::dispatch` puts a hand-off in its bot's queue |
| `team.handoffs/v1` | `HandoffStorePort`: queue, claim, change, limits |
| `team.blackboard/v1` | Facts and plans that bots share |
| `team.inbox/v1` | The older list of hand-offs. The Inbox itself is the `inbox` brick |

**Tables:** `team_branches`, `team_blackboard`, `team_room_plans`, `team_steers`, `team_btw_notes`, `team_inbox`, `team_rules`.

Revision 2 closes the rows that an earlier version left on "running". Nothing had started them.

**Remove it:** remove `team-runner` first. The tables stay.
