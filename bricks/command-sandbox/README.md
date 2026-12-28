# command-sandbox (`command.sandbox/v1`)

Optional OS-level command sandbox using Linux `bwrap` (bubblewrap). **Off by default** per Moo's 2026-12-24 decision.

## Contract
- `command.sandbox/v1`

## Tables
- `command_sandbox_policy`: global defaults (`global_enabled`, `block_network`)
- `command_sandbox_bots`: per-bot mode overrides (`inherit`, `on`, `off`)

## Behavior when enabled
- Binds system directories (`/usr`, `/bin`, `/lib`, `/lib64`, `/etc`) read-only
- Binds the bot's workspace and writable project folders read-write
- Binds read-only extra folders read-only
- Mounts a private `/tmp` and `/proc` and optionally isolates the network namespace (`--unshare-net`, which also blocks loopback access to Catbot's Home Door)

## Removal
Remove `command-sandbox` from `crates/catbot-server/Cargo.toml`, `assembly.rs`, and `routes/sandbox.rs`. `workspace-tools` continues running normally without it.
