# codex-starter

Resolves which Codex Markdown vault Catbot V2 should use and creates a generic starter `VaultCodex` inside Catbot's data folder when none is found.

- **Contract:** `codex.starter/v1`
- **Tables:** none (the host persists `codex.path` and `codex.source` in the existing ledger settings table)
- **Public API:**
  - `resolve(inputs) -> CodexChoice` (pure: checks inputs and directory presence, writes nothing)
  - `prepare(dir) -> io::Result<Report>` (writes only missing starter folders and files; never overwrites or deletes existing files)
  - `CodexStarterPort` trait + `StarterCodex` default implementation for brick substitution
- **How to remove it:** omit or replace the `CodexStarterPort` implementation in `crates/catbot-server/src/assembly.rs`. Catbot V2 boots and works with no Codex.
