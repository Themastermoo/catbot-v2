# engine-usage

**Job:** count what each bot used on each AI, by day. Contract: `engine.usage/v1`.

- It is a `UsageSink` (`engine-port`): `engine-hub` tells it about each turn as it ends.
- `summary(days)`: totals by bot and by AI, newest days only. Days are this computer's.

Table: `engine_usage_days` (engine, bot, model, day, turns, tokens, and how many turns were guesses).
Remove its line in `assembly.rs` and the route; the table stays until someone deletes it.
