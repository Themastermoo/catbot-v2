# chat-hub

**Job:** bots, their chats, and running their turns.

**Provides:** `chat.hub/v1` (`SqliteChatHub`), `turn.run/v1` (`TurnRunnerHandle`), `turn.events/v1`.

**Needs, from the host (`links.rs`):**

| Trait | For |
|---|---|
| `ChatEngine` | runs an AI (`engine.turn/v1`) and says what kind it is |
| `ToolProviderPort`, twice | the tools, and the same on demand for a short memory |
| `ApprovalAskPort` | questions |
| `ChatHost` | events, what a bot is told, its folders, files, the tools door |

**How a turn goes:** `submit` saves the message and a queue row, and answers. One turn runs at a
time in a chat. The runner asks the AI, runs the tools it calls, and asks again until it answers
without any. Before each step `context-fit` makes the request fit. The words so far are kept when
a turn stops, fails, or Catbot closes; `continue_thread` goes on from there.

- An AI on this computer has no limit on rounds. A step that fails is tried again after 2 seconds,
  then 4, to a minute at most, until it works or the person presses Stop (`RunnerSettings`).
- A one-off question (a name, a summary) has no tools and an empty folder, goes to the bot's own AI
  and to no fallback.
- `/compact` and `/context` also work as messages.
- What a turn changed in the bot's folder is a row in `thread_checkpoints`, with undo and redo. Two
  chats of a bot that work at once share the folder, so each may list the other's changes.

**Tables** (block `chat`): `bot_profiles`, `bot_teams`, `bot_team_members`, `chat_threads`,
`chat_messages`, `chat_turn_queue`, `chat_sessions`, `thread_checkpoints`, `chat_v1_import_map`.
Checkpoint rows with an empty `store` were made in the person's own folder by an older Catbot;
they are never used.

**To remove it:** drop the manifest line, `routes/chat.rs`, and the links in `assembly.rs`. The tables
can stay.
