# update-manager (`update.manager/v1`)

Manages rollback snapshots (`<home_dir>/updates/snapshots/`), settled-version tracking (after a build stays healthy for 20s), and safe rollback that always preserves today's database beside the restored copy.

## Contract
- `update.manager/v1`

## Removal
Remove `update-manager` from `crates/catbot-server/Cargo.toml`, `assembly.rs`, and `routes/ops.rs`.
