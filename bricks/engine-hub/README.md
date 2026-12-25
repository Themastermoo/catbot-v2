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
    pub why_switched: Option<String>,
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
   Each call's text starts afresh: put an empty line between the texts of two rounds.
5. Save `outcome.session` with the chat **even when it is None**, and give it back in `turn.session` next time. After a
   fallback answered, the bot's own AI must start a new conversation, or it won't know what was said.
6. Account programs (Claude Code, Codex, ACP, Pi) run their own tools. Give them Catbot's with `turn.tools_door`.
7. A stopped turn is `Err` with `FailureKind::Cancelled`. The words so far already went to the observer.
   `failure.session` is the conversation as far as it got: save it, so "Continue" goes on from there.
8. `FailureKind::TooLong` comes back at once, with `holds_tokens` when the AI said it. Shorten the chat and call again.
   For Claude Code, `/compact` as the message of a saved session is its own way to do that.
9. `stop_reason` `stalled` or `length` means the answer isn't complete: offer Continue.

A one-off question (`turn.bare`: a chat's name, a summary) gives the AI no tools, no files and nobody to ask. Chat APIs,
local models and Claude Code can be asked so; the other account programs refuse (`answers_bare`).

## Who answers

- The bot's own AI is tried at every message, even when it was at its limit a moment ago.
- When it can't answer and has said nothing, the bot's list is tried in order. An AI on the list that isn't set up, or is
  at a limit, is passed over. Each switch is a `Notice`, never part of the reply.
- Only the list is used. A bot on this computer never goes online unless the person put an online AI on its list.
- An online AI that is out of reach is tried once more after 5 seconds. A model on this computer is tried again until
  Stop (`set_local_patience` changes that). A saved conversation that fails at once is replaced by a new one, but not
  after a step has run.
- Limits are read from the AI's own words (`limits.rs`), with the time they lift, and kept in memory.

## The rest

- `list_engines`, `describe_engine`, `list_models(id, ask, again)`, `limit_lines`.
- `start_install`, `install_state`, `latest`. `start_login`, `login_status`, `submit_login_code`, `cancel_login`,
  `openrouter_back`, `sign_out_plan`.
- `set_usage_sink`: told what each turn used.
- Account programs ask through a helper, which is the host's own program: `engine_bridge::run_if_asked()` must be the
  first call in `main`. See `engine-bridge`.
- Tests give `HubParts::at(Homes::at(catbot, user))`, so nobody's own sign-ins are read and no browser opens.

Contracts: provides `engine.hub/v1`; uses `engine.turn/v1`, `turn.events/v1`, `approval.ask/v1`. Tables: none. Keys are in
`<catbot>/secrets/api_keys.json`, for this user only. It is required: without it no bot can answer.
