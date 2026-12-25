# workspace-tools

**Job:** file and command work confined to a bot's folder, and checkpoints of that folder.

**Contracts:** `bot.tools/v1` (`WorkspaceToolProvider`: read, list, search, write, edit, run), `tools.exec/v1`
(`WorkspaceTools`), `tools.checkpoint/v1` (`checkpoints::Checkpoints`).

**Needs:** `approval.ask/v1`, and `BotFolders` from the host (which folders a bot may use now).

**Commands** run in the bot's folder but can reach outside it, so they ask unless the bot runs
everything. One that names a read-only or hidden place, or a word in `each_time` (Catbot's own
address), asks every time, at full access too. That reads the words only: a script can still get
there. "Always" covers a program and its subcommand, never a line that could hide more.

**Tables:** none. The caller keeps the snapshot ids.

**Checkpoints** live in the store folder the host names, one private git repository for each
folder. The person's own `.git` is never read or changed. An undo brings back only the files that
turn changed; a file that changed again since is kept and named. Files that the folder's
`.gitignore` leaves out, build output and attachments are not in the snapshots. Empty folders a
turn made stay behind. Without git there is simply no checkpoint.

**To remove it:** drop the manifest line in `assembly.rs` and the crate's callers. The store
folder can be deleted; only undo is lost.
