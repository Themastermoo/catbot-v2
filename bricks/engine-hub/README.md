# engine-hub

**Job:** the list of AIs, which one is ready, and which one answers. It holds the catalogue, the keys, the choice,
the fallbacks and the limits. The drivers (`engine-api`, `engine-claude`, …) run the turns.

## Run a turn (`engine.turn/v1`)

```rust
use engine_port::{EngineFailure, EngineTurn, TurnLinks};

pub async fn run_turn_streaming(
    &self,
    engine_id: &str,
    turn: EngineTurn,              // messages, folders, session, tools_door, images, max_context
    fallbacks: &[FallbackEntry],
    links: TurnLinks,              // observer, asks, cancel, steering
) -> Result<HubOutcome, EngineFailure>;

pub struct HubOutcome {
    pub engine_id: String,         // who answered, after any fallback
    pub engine_name: String,
    pub switched: bool,
    pub outcome: engine_port::EngineOutcome, // text, tool_calls, usage, context, session, model
}
```

How to use it from a chat:

1. Fill `EngineTurn::new(turn_id, bot_id, workspace)`. Put the whole chat in `messages`.
2. Keep `links.steering.clone()` to put words into the running turn. `send` answers false when the AI can't take them.
3. Text, thinking, tools and notices go to `links.observer` as they happen. A switch to another AI is a `Notice`.
4. `outcome.tool_calls` not empty (chat APIs only): run them, push `EngineMessage::Assistant { text, tool_calls }` and one
   `EngineMessage::ToolResult` for each, and call again **with `engine_id = result.engine_id`**, so the turn stays on
   the AI that is answering.
5. Save `outcome.session` with the chat, and give it back in `turn.session` next time.
6. Account programs (Claude Code, Codex, ACP, Pi) run their own tools. Give them Catbot's with `turn.tools_door`.
7. A stopped turn is `Err` with `FailureKind::Cancelled`. The words so far already went to the observer.

`run_turn_with_fallbacks` is the older call: one answer in one piece, every question refused. It stays until chat
uses the call above.
