# update-manager (`update.manager/v1`)

Manages rollback snapshots (`<home_dir>/updates/snapshots/`), settled-version tracking (after a build stays healthy for 20s), and safe rollback that always preserves today's database beside the restored copy.

## Contract
- `update.manager/v1`

## Removal
Remove `update-manager` from `crates/catbot-server/Cargo.toml`, `assembly.rs`, and `routes/ops.rs`.

## Recovery procedure

Use **Settings → Updates & Recovery** to save a snapshot. Check that the snapshot lists both the binary and database. Older snapshots marked `db=no` contain no chat backup.

The desktop Restore button replaces only the binary. Quit and relaunch Catbot V2 to use it.

For database recovery, quit Catbot V2 from the tray first. Run `bash scripts/go-back.sh` from the source checkout. Select a trusted snapshot and confirm database recovery. The script builds the small Rust recovery tool with Cargo offline, using the locked dependencies. It targets this checkout's release binary and the database under `CATBOT_V2_HOME` or `~/.local/share/catbot-v2`. It prints the path of the preserved database after success.

The helper refuses a busy database. Close other users of the database before retrying. The binary and database are separate files. If binary replacement fails after the database restore, keep the preserved copy and check both files before relaunching.
