# tool-shelf

**Job:** one list of tools for a bot, made from every brick that gives some (`bot.tools/v1`).

- `ToolShelf`: put providers on it; it is a `ToolProviderPort` itself. The first provider with a
  name keeps it. A call reaches a tool only when the bot has it at that moment.
- `OnDemand`: the same tools for a model with a short memory. The providers named in `full` are
  listed whole; the rest are a line each in `catbot_tool`, looked up with `catbot_tool_details`.
- `ToolDoor`: the same tools for account programs, as MCP over HTTP (JSON-RPC by POST). `open`
  makes a random key for one turn; dropping the `DoorPass` ends the key and what it was running.
  The host serves `ToolDoor::answer` on the home door only. `with_pictures`: pictures that a tool
  made go along as pictures, at most four.

**Tables:** none. **To remove it:** give chat-hub another `ToolProviderPort`, and no door.
