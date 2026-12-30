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

# Remap local build paths so shipped Windows binaries do not leak $HOME or the checkout path.
CARGO_HOME_DIR="${CARGO_HOME:-$HOME/.cargo}"
RUSTUP_HOME_DIR="${RUSTUP_HOME:-$HOME/.rustup}"
SEP=$'\x1f'
ENCODED_RUSTFLAGS="${CARGO_ENCODED_RUSTFLAGS:-}"
if [[ -z "$ENCODED_RUSTFLAGS" && -n "${RUSTFLAGS:-}" ]]; then
  read -r -a _existing_flags <<< "$RUSTFLAGS"
  for _f in "${_existing_flags[@]}"; do
    ENCODED_RUSTFLAGS="${ENCODED_RUSTFLAGS:+${ENCODED_RUSTFLAGS}${SEP}}${_f}"
  done
fi
for _remap in \
  "--remap-path-prefix=${HOME}=/home/builder" \
  "--remap-path-prefix=${CARGO_HOME_DIR}=/cargo" \
  "--remap-path-prefix=${RUSTUP_HOME_DIR}=/rustup" \
  "--remap-path-prefix=${REPO}=/catbot-v2"; do
  ENCODED_RUSTFLAGS="${ENCODED_RUSTFLAGS:+${ENCODED_RUSTFLAGS}${SEP}}${_remap}"
done

C_REMAP="-ffile-prefix-map=${HOME}=/home/builder -ffile-prefix-map=${CARGO_HOME_DIR}=/cargo -ffile-prefix-map=${REPO}=/catbot-v2"
BUILD_CFLAGS="${CFLAGS:+$CFLAGS }${C_REMAP}"
BUILD_CXXFLAGS="${CXXFLAGS:+$CXXFLAGS }${C_REMAP}"

say "Building Catbot V2 for Windows ($TARGET, v$VERSION)..."
CARGO_NET_OFFLINE="${CARGO_NET_OFFLINE:-true}" \
  CARGO_ENCODED_RUSTFLAGS="$ENCODED_RUSTFLAGS" \
  CFLAGS="$BUILD_CFLAGS" \
  CXXFLAGS="$BUILD_CXXFLAGS" \
  CFLAGS_x86_64_pc_windows_gnu="${CFLAGS_x86_64_pc_windows_gnu:+$CFLAGS_x86_64_pc_windows_gnu }${C_REMAP}" \
  CXXFLAGS_x86_64_pc_windows_gnu="${CXXFLAGS_x86_64_pc_windows_gnu:+$CXXFLAGS_x86_64_pc_windows_gnu }${C_REMAP}" \
  cargo build --release --target "$TARGET" -p catbot-app -p catbot-cli

rm -rf "$OUT" "$REPO/dist/catbot-v2-windows.zip"
mkdir -p "$OUT/app"
cp "target/$TARGET/release/catbot-v2.exe" "$OUT/app/CatbotV2.exe"
cp "target/$TARGET/release/catbot.exe" "$OUT/app/catbot-cli.exe"
LOADER="$(find "target/$TARGET" -path '*webview2-com-sys*/out/x64/WebView2Loader.dll' 2>/dev/null | head -1 || true)"
if [[ -n "$LOADER" ]]; then
  cp "$LOADER" "$OUT/app/"
fi
printf '{ "version": "%s", "platform": "windows-x86_64" }\n' "$VERSION" > "$OUT/app/version.json"
if [[ -f "crates/catbot-app/assets/icon/catbot-v2.ico" ]]; then
  cp "crates/catbot-app/assets/icon/catbot-v2.ico" "$OUT/app/catbot-v2.ico"
fi
cp scripts/windows/install.ps1 scripts/windows/Uninstall.ps1 scripts/windows/Install.cmd "$OUT/"
cp scripts/windows/Install.cmd "$OUT/Install Catbot V2.cmd"
sed -i 's/\r*$/\r/' "$OUT/Install.cmd" "$OUT/Install Catbot V2.cmd" "$OUT/install.ps1" "$OUT/Uninstall.ps1"

(cd "$REPO/dist" && zip -qr catbot-v2-windows.zip catbot-v2-windows)
GIT_COMMIT="$(git rev-parse HEAD 2>/dev/null || echo unknown)"
printf '{"version":"%s","git_commit":"%s","artifact":"catbot-v2-windows.zip"}\n' "$VERSION" "$GIT_COMMIT" \
  > "$REPO/dist/catbot-v2-windows.zip.build.json"
say "Done: dist/catbot-v2-windows.zip ($(du -h "$REPO/dist/catbot-v2-windows.zip" | cut -f1)), Catbot V2 $VERSION"
