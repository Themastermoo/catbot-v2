#!/usr/bin/env bash
# Builds the standalone Catbot V2 native desktop binary (plus optional Studio V2 companion)
# and installs the Catbot V2 icons, KDE/freedesktop application menu entry, and Desktop icon.
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
STUDIO_ROOT="$(cd "$REPO_ROOT/.." && pwd)/Catbot-StudioV2"
ICON_SRC="$REPO_ROOT/crates/catbot-app/assets/icon"
ICON_BASE="${XDG_DATA_HOME:-$HOME/.local/share}/icons/hicolor"
APP_DIR="${XDG_DATA_HOME:-$HOME/.local/share}/applications"
DESKTOP_DIR="${XDG_DESKTOP_DIR:-$HOME/Desktop}"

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
for sz in 16 32 48 64 128 256 512; do
    install -Dm644 "$ICON_SRC/catbot-v2-${sz}.png" "$ICON_BASE/${sz}x${sz}/apps/catbot-v2.png"
done
install -Dm644 "$ICON_SRC/catbot-v2.svg" "$ICON_BASE/scalable/apps/catbot-v2.svg"

ICON_ABS="$ICON_BASE/256x256/apps/catbot-v2.png"

DESKTOP_CONTENT="[Desktop Entry]
Type=Application
Name=Catbot V2
GenericName=Local-First AI Workspace
Comment=Catbot V2 modular local-first bots, projects, voice, and Local Skydive
Exec=\"${BIN_PATH}\"
Path=${REPO_ROOT}
Icon=${ICON_ABS}
Terminal=false
Categories=Network;Chat;Utility;
Keywords=catbot;catbotv2;ai;bots;ollama;local;studio;skydive;
StartupNotify=true
StartupWMClass=catbot-v2
X-CatbotV2-Installed-By=${REPO_ROOT}/scripts/install-app.sh
"

echo "==> Installing application menu entry ($APP_DIR/catbot-v2.desktop)..."
mkdir -p "$APP_DIR"
rm -f "$APP_DIR/dev.catbot.v2.desktop"
printf '%s' "$DESKTOP_CONTENT" > "$APP_DIR/catbot-v2.desktop"
chmod 644 "$APP_DIR/catbot-v2.desktop"

if [[ -d "$DESKTOP_DIR" ]]; then
    echo "==> Installing double-click Desktop shortcut ($DESKTOP_DIR/Catbot V2.desktop)..."
    printf '%s' "$DESKTOP_CONTENT" > "$DESKTOP_DIR/Catbot V2.desktop"
    chmod 755 "$DESKTOP_DIR/Catbot V2.desktop"
    if command -v gio >/dev/null 2>&1; then
        gio set "$DESKTOP_DIR/Catbot V2.desktop" metadata::trusted true 2>/dev/null || true
    fi
fi

echo "==> Refreshing desktop and icon caches..."
if command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database "$APP_DIR" 2>/dev/null || true
fi
if command -v gtk-update-icon-cache >/dev/null 2>&1; then
    gtk-update-icon-cache -f -t "$ICON_BASE" 2>/dev/null || true
fi
rm -f "${XDG_CACHE_HOME:-$HOME/.cache}/icon-cache.kcache" 2>/dev/null || true
if command -v kbuildsycoca6 >/dev/null 2>&1; then
    kbuildsycoca6 --noincremental 2>/dev/null || true
elif command -v kbuildsycoca5 >/dev/null 2>&1; then
    kbuildsycoca5 --noincremental 2>/dev/null || true
fi

echo "==> Installed Catbot V2 cleanly!"
echo "    Binary:  $BIN_PATH"
echo "    Menu:    $APP_DIR/catbot-v2.desktop"
if [[ -d "$DESKTOP_DIR" ]]; then
    echo "    Desktop: $DESKTOP_DIR/Catbot V2.desktop"
fi
