#!/usr/bin/env bash
# Offline rollback helper for an installed Linux Catbot V2 bundle (no Rust toolchain required).
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
HOME_DIR="${CATBOT_V2_HOME:-$HOME/.local/share/catbot-v2}"
INSTALL_DIR="${CATBOT_V2_INSTALL_DIR:-$HOME/.local/lib/catbot-v2}"
TARGET_BIN="${1:-$INSTALL_DIR/catbot-v2}"

if [[ -x "$SCRIPT_DIR/catbot-rollback" ]]; then
    ROLLBACK_BIN="$SCRIPT_DIR/catbot-rollback"
elif [[ -x "$INSTALL_DIR/catbot-rollback" ]]; then
    ROLLBACK_BIN="$INSTALL_DIR/catbot-rollback"
else
    echo "ERROR: catbot-rollback binary not found next to go-back.sh or in $INSTALL_DIR." >&2
    exit 1
fi

exec "$ROLLBACK_BIN" "$HOME_DIR" "$TARGET_BIN"
