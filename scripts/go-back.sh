#!/usr/bin/env bash
# Catbot V2 CLI rollback helper: restores a snapshot from ~/.local/share/catbot-v2/updates/snapshots/
# while always keeping today's database set aside beside it.
set -euo pipefail
HOME_DIR="${CATBOT_V2_HOME:-$HOME/.local/share/catbot-v2}"
SNAP_DIR="$HOME_DIR/updates/snapshots"
TARGET_BIN="$(cd "$(dirname "$0")/.." && pwd)/target/release/catbot-v2"

if [[ ! -d "$SNAP_DIR" ]]; then
  echo "No rollback snapshots found in $SNAP_DIR."
  exit 1
fi

mapfile -t SNAPS < <(ls -1r "$SNAP_DIR" 2>/dev/null || true)
if [[ ${#SNAPS[@]} -eq 0 ]]; then
  echo "No rollback snapshots found."
  exit 1
fi

echo "Available Catbot V2 rollback snapshots:"
for i in "${!SNAPS[@]}"; do
  s="${SNAPS[$i]}"
  ver="$(grep -o '"version": *"[^"]*"' "$SNAP_DIR/$s/manifest.json" 2>/dev/null | head -1 || true)"
  echo "  [$((i+1))] $s ($ver)"
done

read -rp "Pick snapshot number to restore (1-${#SNAPS[@]}): " pick
idx=$((pick - 1))
SNAP="${SNAPS[$idx]:-}"
[[ -n "$SNAP" && -d "$SNAP_DIR/$SNAP" ]] || { echo "Invalid selection."; exit 1; }

if [[ -f "$SNAP_DIR/$SNAP/catbot-v2.bin" ]]; then
  mkdir -p "$(dirname "$TARGET_BIN")"
  cp "$SNAP_DIR/$SNAP/catbot-v2.bin" "$TARGET_BIN.rollback.tmp"
  chmod +x "$TARGET_BIN.rollback.tmp"
  mv "$TARGET_BIN.rollback.tmp" "$TARGET_BIN"
  echo "Restored binary -> $TARGET_BIN"
fi

if [[ -f "$SNAP_DIR/$SNAP/catbot.db" ]]; then
  read -rp "Also restore database from this snapshot? (today's DB will be saved aside) [y/N]: " ans
  if [[ "$ans" =~ ^[Yy]$ ]]; then
    DB="$HOME_DIR/catbot-v2.db"
    if [[ -f "$DB" ]]; then
      ASIDE="$HOME_DIR/catbot-before-rollback-$(date +%Y%m%d-%H%M%S).db"
      cp "$DB" "$ASIDE"
      echo "Saved today's database aside -> $ASIDE"
    fi
    cp "$SNAP_DIR/$SNAP/catbot.db" "$DB"
    echo "Restored database -> $DB"
  fi
fi
echo "Rollback complete. Quit Catbot V2 from the tray and relaunch."
