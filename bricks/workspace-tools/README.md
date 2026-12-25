# workspace-tools

**Job:** file and command work confined to a bot's folder, and checkpoints of that folder.

**Contracts:** `tools.exec/v1` (`WorkspaceTools`), `tools.checkpoint/v1` (`checkpoints::Checkpoints`).

**Tables:** none. The caller keeps the snapshot ids.

**Checkpoints** live in the store folder the host names, one private git repository for each
folder. The person's own `.git` is never read or changed. An undo brings back only the files that
turn changed; a file that changed again since is kept and named. Files that the folder's
`.gitignore` leaves out, build output and attachments are not in the snapshots. Empty folders a
turn made stay behind. Without git there is simply no checkpoint.

**To remove it:** drop the manifest line in `assembly.rs` and the crate's callers. The store
folder can be deleted; only undo is lost.
