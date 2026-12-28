# expansion-hub (`expansion.hub/v1`)

Manages out-of-process, license-firewalled Catbot V2 expansions (e.g. Studio V2, 3D Studio, CAD Studio).

## Contract
- `expansion.hub/v1`

## Tables
- `expansion_hub_entries`: installed expansion manifests, loopback endpoints, launch commands, and per-expansion server-side keys.

## Safety
- Refuses any non-loopback endpoint (`127.0.0.1`, `localhost`, `[::1]` only).
- Keys stay server-side; public views return `has_key` only.
- Cleanly terminates all supervised child processes on drop (`stop_all`).

## Removal
Remove `expansion-hub` from `crates/catbot-server/Cargo.toml`, `assembly.rs`, and `routes/expansions.rs`.
