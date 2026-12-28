#!/usr/bin/env bash
# Builds the standalone Catbot V2 native desktop binary (plus optional Studio V2 companion)
# and installs the Catbot V2 icons, KDE/freedesktop application menu entry, and Desktop icon.
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
STUDIO_ROOT="$(cd "$REPO_ROOT/.." && pwd)/Catbot-StudioV2"
ICON_SRC="$REPO_ROOT/crates/catbot-app/assets/icon"
ICON_BASE="${XDG_DATA_HOME:-$HOME/.local/share}/icons/hicolor"
APP_DIR="${XDG_DATA_HOME:-$HOME/.local/share}/applications"

# shellcheck source=linux/desktop-common.sh
source "$REPO_ROOT/scripts/linux/desktop-common.sh"
trap 'catbot_cleanup_tmp_files' EXIT INT TERM
DESKTOP_DIR="$(catbot_desktop_dir)"

echo "==> Building Catbot V2 standalone desktop app (--release --offline)..."
(cd "$REPO_ROOT" && cargo build --release -p catbot-app --offline)
BIN_PATH="$REPO_ROOT/target/release/catbot-v2"

if [[ ! -x "$BIN_PATH" ]]; then
    echo "ERROR: Expected built binary at $BIN_PATH" >&2
    exit 1
fi

if [[ -f "$STUDIO_ROOT/Cargo.toml" ]]; then
    echo "==> Building Catbot Studio V2 companion engine (--release --offline)..."
    (cd "$STUDIO_ROOT" && cargo build --release -p studio-engine --offline)
fi

echo "==> Installing Catbot V2 icons into $ICON_BASE..."
catbot_install_icons "$ICON_SRC" "$ICON_BASE"

echo "==> Installing application menu entry ($APP_DIR/catbot-v2.desktop)..."
rm -f -- "$APP_DIR/dev.catbot.v2.desktop"
catbot_install_desktop_entries \
    "$BIN_PATH" \
    "$REPO_ROOT" \
    "$ICON_BASE" \
    "$APP_DIR" \
    "$DESKTOP_DIR" \
    "$REPO_ROOT/scripts/install-app.sh"

echo "==> Refreshing desktop and icon caches..."
catbot_refresh_desktop_caches "$ICON_BASE" "$APP_DIR"

echo "==> Installed Catbot V2 cleanly!"
echo "    Binary:  $BIN_PATH"
echo "    Menu:    $APP_DIR/catbot-v2.desktop"
if [[ -n "$DESKTOP_DIR" && -d "$DESKTOP_DIR" ]]; then
    echo "    Desktop: $DESKTOP_DIR/Catbot V2.desktop"
fi
