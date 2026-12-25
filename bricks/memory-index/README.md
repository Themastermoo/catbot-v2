# memory-index

**Job:** finds notes in Markdown vaults, and keeps the rules of the bots' memory vault.

**Contracts:** `memory.query/v1` (`SqliteMemoryIndex::search`), `memory.map/v1`, `bot.tools/v1`
(`MemoryToolProvider`: `memory_search`, `memory_read`). **Needs:** `MemoryReaders` from the host.

- `refresh` reads only new and changed notes. The host calls it at the start and then from time to
  time. A folder that is missing keeps its old index.
- In the bank `catbot-memory`, `Bots/<name>.md` and `Journal/<date> <name>.md` belong to that bot.
  Other bots don't find or open them. The person reads everything.
- `MemoryAccess::denied_banks` keeps a bank (the Codex, another bot's project) from a bot.
- `vault` makes the memory vault, a bot's own note, and what a bot is told about both. `map` lists
  a vault for a bot's instructions.

A bot that runs shell commands can still open files that these rules leave out: commands ask first.

**Tables:** `memory_banks`, `memory_files`, `memory_fts`. **To remove it:** drop the manifest line
and the providers; the tables can stay.
