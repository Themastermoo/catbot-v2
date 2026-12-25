# engine-bridge

**Job:** the small MCP server that an account program (Claude Code, Codex, an ACP agent, Pi) starts for one turn.
It carries the program's approval questions, and Catbot's own tools, between the program and the running turn.

```text
program ──MCP on stdin/stdout──▶ helper ──private socket──▶ Broker ──▶ approval.ask/v1
                                       └──HTTP, turn's key──▶ the host's tools door
```

**The helper is the host's own program.** A host calls this first in `main`, before anything else:

```rust
if engine_bridge::run_if_asked() { return; }
```

Without that call `Helper::here()` is `None`: account programs then ask nobody, so a step that needs a yes is refused,
and Catbot's tools go to them over HTTP where the program can do that.

- `Broker::start(helper, asker)`: the turn's end. Dropping it closes the socket.
- `tools_server(helper, door, http)`: how a program is told where the tools are.
- Everything that breaks on the way is a refusal.

Contracts used: `engine.turn/v1`, `approval.ask/v1`. Tables: none.
