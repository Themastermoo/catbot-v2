#!/usr/bin/env bash
# Use the same verified restore path as the desktop app, without starting Catbot.
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd)"
home_dir="${CATBOT_V2_HOME:-$HOME/.local/share/catbot-v2}"
exec cargo run --manifest-path "$root/Cargo.toml" --offline --locked --quiet \
    -p update-manager --bin catbot-rollback -- "$home_dir" "$root/target/release/catbot-v2"
