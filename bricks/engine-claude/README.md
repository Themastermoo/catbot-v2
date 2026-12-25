# engine-claude

**Job:** `engine.turn/v1` on Claude Code, with the person's own sign-in and plan. One process for each turn.

- `claude -p` with stream-json both ways. The conversation goes on through Claude's own session id.
- Words, thinking and steps go to the observer as they come. Steering writes another line to the running program.
- Steps that need a yes, and Claude's own questions (`AskUserQuestion`), go to `approval.ask/v1` through
  `engine-bridge`. Without its helper they are refused, and the chat is told.
- The machine's own Claude settings, MCP servers and CLAUDE.md stay out (`--strict-mcp-config`).
- Read-only folders get a deny rule that holds at every approval level.
- An Anthropic key in the environment is hidden from it when it has a subscription, so the key is never billed.
- `/compact` as the message of a resumed session is Claude Code's own compaction.

Tables: none. Remove it from `engine-hub`, then delete the folder.
