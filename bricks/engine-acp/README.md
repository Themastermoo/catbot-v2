# engine-acp

**Job:** `engine.turn/v1` on agent programs that speak the Agent Client Protocol: Antigravity, Grok CLI, GitHub
Copilot, Cursor, OpenCode, Qwen Code, Kimi, Droid, Cline, Kiro, Hermes, DeepSeek Harness, Muse Code, OMP, Command Code.

- `AcpDriver::new(Agent, helper)`. `profiles.rs` has how each is started.
- Permission questions go to `approval.ask/v1`. A change in a read-only folder is refused at every level.
- File requests are served inside the bot's folders only, links followed. A write nobody said yes to asks.
- A loaded session replays its chat first; that is left out of the reply. A lost session starts again with the chat.
- The model and the thinking level are set on the session. What the agent offers is kept in
  `<catbot>/agents/<id>/models.json` and `thinking.json`; `ask_models` asks without a chat.
- **Antigravity** is the unmodified program on a Google profile of Catbot's own. A question from it is put in the
  reply; Catbot never answers it.
- **Grok** takes words into a running turn. For that Catbot adds one line to a signed-in Grok's `config.toml`, unless
  the person chose something there. The others answer false to `Steering::send`.
- Agents don't say what they used: the usage is a guess, and marked so.

Tables: none. Remove it from `engine-hub`, then delete the folder.
