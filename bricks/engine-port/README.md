# engine-port

**Job:** the contract `engine.turn/v1`: one AI runs one turn. Types and traits only.

- `EngineDriver::run_turn(EngineTurn, TurnLinks) -> Result<EngineOutcome, EngineFailure>`
- `TurnLinks`: the observer (`turn.events/v1`), the questions (`approval.ask/v1`), the cancel, and `Steering`.
- `UsageSink`: told what each turn used.

Rules:

- `Text` events are additions. `EngineOutcome::text` is the same words in one piece.
- `prompt_tokens` counts the cached part too.
- A chat API runs **one round**. When `tool_calls` is not empty, the caller runs the tools, adds the `Assistant`
  message and one `ToolResult` for each call, and calls again. An account program runs its tools itself.
- A session belongs to one AI. Give it only to that AI.
- Drivers ask for each step. They remember no answer: the approval desk keeps "for this turn" and "always".

Tables: none. To remove it, remove the engine bricks first.
