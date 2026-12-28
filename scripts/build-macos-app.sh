#!/usr/bin/env bash
# Builds Catbot V2 for macOS (arm64 or x86_64), packages a signed (ad-hoc) Catbot V2.app bundle,
# verifies architecture and path-remapping hygiene, and writes dist/catbot-v2-<version>-macos-<arch>.zip
# plus .sha256 and .build.json sidecars.
#
# Usage:
#   ./scripts/build-macos-app.sh <arm64|x86_64>
set -euo pipefail

ARCH="${1:-}"
case "$ARCH" in
  arm64)
    TARGET="aarch64-apple-darwin"
    LIPO_ARCH="arm64"
    ;;
  x86_64)
    TARGET="x86_64-apple-darwin"
    LIPO_ARCH="x86_64"
    ;;
  *)
    echo "Usage: $0 <arm64|x86_64>" >&2
    exit 1
    ;;
esac

if [[ "$(uname -s)" != "Darwin" ]]; then
  echo "ERROR: scripts/build-macos-app.sh must run on macOS (Darwin)." >&2
  exit 1
fi

REPO="$(cd "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$REPO"

VERSION="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)"
if [[ -z "$VERSION" ]]; then
  echo "ERROR: Could not parse workspace version from Cargo.toml." >&2
  exit 1
fi
# Apple's CFBundleVersion must be dot-separated integers (strip any -alpha.0 suffix).
BUNDLE_VERSION="${VERSION%%-*}"
GIT_COMMIT="$(git rev-parse HEAD 2>/dev/null || echo unknown)"
MIN_MACOS="${MACOSX_DEPLOYMENT_TARGET:-13.0}"

# Remap build paths so shipped Mach-O binaries do not embed builder $HOME or workspace paths.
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

echo "==> Building Catbot V2 v${VERSION} for macOS ${ARCH} (${TARGET}, min macOS ${MIN_MACOS})..."
MACOSX_DEPLOYMENT_TARGET="$MIN_MACOS" \
  CARGO_ENCODED_RUSTFLAGS="$ENCODED_RUSTFLAGS" \
  CFLAGS="$BUILD_CFLAGS" \
  CXXFLAGS="$BUILD_CXXFLAGS" \
  cargo build --release --target "$TARGET" -p catbot-app -p catbot-cli -p update-manager

BIN_DIR="$REPO/target/$TARGET/release"
for bin in catbot-v2 catbot catbot-rollback; do
  if [[ ! -x "$BIN_DIR/$bin" ]]; then
    echo "ERROR: Expected built binary missing: $BIN_DIR/$bin" >&2
    exit 1
  fi
  lipo_out="$(lipo -info "$BIN_DIR/$bin")"
  echo "    lipo: $lipo_out"
  if [[ "$lipo_out" != *"$LIPO_ARCH"* ]]; then
    echo "ERROR: Binary $bin does not match expected architecture $LIPO_ARCH: $lipo_out" >&2
    exit 1
  fi
  if strings "$BIN_DIR/$bin" | grep -iqF -- "$HOME"; then
    echo "ERROR: Builder HOME path leaked into $bin" >&2
    exit 1
  fi
  if strings "$BIN_DIR/$bin" | grep -iqF -- "$REPO"; then
    echo "ERROR: Builder REPO path leaked into $bin" >&2
    exit 1
  fi
done

WORK_ROOT="$(mktemp -d)"
trap 'rm -rf "$WORK_ROOT"' EXIT INT TERM

STAGE="$WORK_ROOT/stage"
APP="$STAGE/Catbot V2.app"
CONTENTS="$APP/Contents"
MACOS_DIR="$CONTENTS/MacOS"
RESOURCES="$CONTENTS/Resources"
mkdir -p "$MACOS_DIR" "$RESOURCES"

install -m 755 "$BIN_DIR/catbot-v2" "$MACOS_DIR/catbot-v2"
install -m 755 "$BIN_DIR/catbot" "$MACOS_DIR/catbot-cli"
install -m 755 "$BIN_DIR/catbot-rollback" "$MACOS_DIR/catbot-rollback"
install -m 644 "$REPO/scripts/macos/README.txt" "$STAGE/README.txt"
printf '{"version":"%s","platform":"macos-%s"}\n' "$VERSION" "$ARCH" > "$RESOURCES/version.json"

# Build CatbotV2.icns from the PNG icon set.
ICONSET="$WORK_ROOT/CatbotV2.iconset"
mkdir -p "$ICONSET"
ICON_SRC="$REPO/crates/catbot-app/assets/icon"
cp "$ICON_SRC/catbot-v2-16.png"  "$ICONSET/icon_16x16.png"
cp "$ICON_SRC/catbot-v2-32.png"  "$ICONSET/icon_16x16@2x.png"
cp "$ICON_SRC/catbot-v2-32.png"  "$ICONSET/icon_32x32.png"
cp "$ICON_SRC/catbot-v2-64.png"  "$ICONSET/icon_32x32@2x.png"
cp "$ICON_SRC/catbot-v2-128.png" "$ICONSET/icon_128x128.png"
cp "$ICON_SRC/catbot-v2-256.png" "$ICONSET/icon_128x128@2x.png"
cp "$ICON_SRC/catbot-v2-256.png" "$ICONSET/icon_256x256.png"
cp "$ICON_SRC/catbot-v2-512.png" "$ICONSET/icon_256x256@2x.png"
cp "$ICON_SRC/catbot-v2-512.png" "$ICONSET/icon_512x512.png"
sips -z 1024 1024 "$ICON_SRC/catbot-v2-512.png" --out "$ICONSET/icon_512x512@2x.png" >/dev/null
iconutil -c icns "$ICONSET" -o "$RESOURCES/CatbotV2.icns"

cat > "$CONTENTS/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleDevelopmentRegion</key>
  <string>en</string>
  <key>CFBundleDisplayName</key>
  <string>Catbot V2</string>
  <key>CFBundleExecutable</key>
  <string>catbot-v2</string>
  <key>CFBundleIconFile</key>
  <string>CatbotV2</string>
  <key>CFBundleIdentifier</key>
  <string>com.catbot.v2</string>
  <key>CFBundleInfoDictionaryVersion</key>
  <string>6.0</string>
  <key>CFBundleName</key>
  <string>Catbot V2</string>
  <key>CFBundlePackageType</key>
  <string>APPL</string>
  <key>CFBundleShortVersionString</key>
  <string>${VERSION}</string>
  <key>CFBundleVersion</key>
  <string>${BUNDLE_VERSION}</string>
  <key>LSMinimumSystemVersion</key>
  <string>${MIN_MACOS}</string>
  <key>NSHighResolutionCapable</key>
  <true/>
  <key>NSSupportsAutomaticGraphicsSwitching</key>
  <true/>
  <key>NSMicrophoneUsageDescription</key>
  <string>Catbot V2 uses the microphone when you talk to a bot using voice chat.</string>
  <key>NSAppTransportSecurity</key>
  <dict>
    <key>NSAllowsLocalNetworking</key>
    <true/>
  </dict>
</dict>
</plist>
EOF

plutil -lint "$CONTENTS/Info.plist"

# Ad-hoc sign the bundle so Apple Silicon macOS allows execution after Gatekeeper override.
codesign --force --deep --sign - "$APP"
codesign --verify --deep --strict "$APP"

ARTIFACT="catbot-v2-${VERSION}-macos-${ARCH}.zip"
mkdir -p "$REPO/dist"
rm -f "$REPO/dist/$ARTIFACT" "$REPO/dist/$ARTIFACT.sha256" "$REPO/dist/$ARTIFACT.build.json"

ditto -c -k --sequesterRsrc "$STAGE" "$REPO/dist/$ARTIFACT"
(cd "$REPO/dist" && shasum -a 256 "$ARTIFACT" > "$ARTIFACT.sha256" && shasum -a 256 -c "$ARTIFACT.sha256")
printf '{"version":"%s","git_commit":"%s","artifact":"%s","platform":"macos-%s"}\n' \
  "$VERSION" "$GIT_COMMIT" "$ARTIFACT" "$ARCH" \
  > "$REPO/dist/$ARTIFACT.build.json"

echo "==> Done: dist/$ARTIFACT ($(du -h "$REPO/dist/$ARTIFACT" | awk '{print $1}'))"
