#!/usr/bin/env bash
# Cross-compiles Catbot V2 for Windows (x86_64-pc-windows-gnu) and packages dist/catbot-v2-windows.zip.
#
# Needs: rustup target add x86_64-pc-windows-gnu, gcc-mingw-w64-x86-64, zip.
set -euo pipefail
cd "$(dirname "$0")/.."
REPO="$(pwd)"
TARGET="x86_64-pc-windows-gnu"
VERSION="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)"
OUT="$REPO/dist/catbot-v2-windows"

say() { printf '\033[1;36m%s\033[0m\n' "$*"; }
stop() { printf '\033[1;31m%s\033[0m\n' "$*" >&2; exit 1; }

command -v x86_64-w64-mingw32-gcc >/dev/null || stop "MinGW missing: sudo apt install gcc-mingw-w64-x86-64"
rustup target list --installed | grep -qx "$TARGET" || stop "Rust Windows target missing: rustup target add $TARGET"

say "Building Catbot V2 for Windows ($TARGET, v$VERSION)..."
CARGO_NET_OFFLINE="${CARGO_NET_OFFLINE:-true}" cargo build --release --target "$TARGET" -p catbot-app -p catbot-cli

rm -rf "$OUT" "$REPO/dist/catbot-v2-windows.zip"
mkdir -p "$OUT/app"
cp "target/$TARGET/release/catbot-v2.exe" "$OUT/app/CatbotV2.exe"
cp "target/$TARGET/release/catbot-cli.exe" "$OUT/app/catbot-cli.exe"
LOADER="$(find "target/$TARGET" -path '*webview2-com-sys*/out/x64/WebView2Loader.dll' 2>/dev/null | head -1 || true)"
if [[ -n "$LOADER" ]]; then
  cp "$LOADER" "$OUT/app/"
fi
printf '{ "version": "%s", "platform": "windows-x86_64" }\n' "$VERSION" > "$OUT/app/version.json"
cp scripts/windows/install.ps1 scripts/windows/Install.cmd "$OUT/"
sed -i 's/\r*$/\r/' "$OUT/Install.cmd" "$OUT/install.ps1"

(cd "$REPO/dist" && zip -qr catbot-v2-windows.zip catbot-v2-windows)
say "Done: dist/catbot-v2-windows.zip ($(du -h "$REPO/dist/catbot-v2-windows.zip" | cut -f1)), Catbot V2 $VERSION"
