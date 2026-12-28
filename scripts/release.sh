#!/usr/bin/env bash
# Builds Catbot V2 release artifacts into dist/ with SHA-256 checksums and release.json.
set -euo pipefail
cd "$(dirname "$0")/.."
REPO="$(pwd)"
VERSION="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)"
OUT="$REPO/dist/v$VERSION"
mkdir -p "$OUT"

echo "==> Building Linux release binary (--release --offline)..."
CARGO_NET_OFFLINE=true cargo build --release --offline -p catbot-app -p catbot-cli

STAGE="$OUT/catbot-v2-linux-x86_64"
rm -rf "$STAGE"
mkdir -p "$STAGE"
cp target/release/catbot-v2 "$STAGE/"
cp target/release/catbot-cli "$STAGE/"
cp scripts/install-app.sh scripts/go-back.sh "$STAGE/"
printf '{"version":"%s","platform":"linux-x86_64"}\n' "$VERSION" > "$STAGE/version.json"
tar -C "$OUT" -czf "$OUT/catbot-v2-$VERSION-linux-x86_64.tar.gz" catbot-v2-linux-x86_64
rm -rf "$STAGE"

if [[ -f "$REPO/dist/catbot-v2-windows.zip" ]]; then
  cp "$REPO/dist/catbot-v2-windows.zip" "$OUT/catbot-v2-$VERSION-windows-x86_64.zip"
fi
if [[ -f "$REPO/dist/catbot-v2.apk" ]]; then
  cp "$REPO/dist/catbot-v2.apk" "$OUT/catbot-v2-$VERSION-android.apk"
fi

(cd "$OUT" && sha256sum catbot-v2-* > CHECKSUMS.txt)
printf '{"version":"%s","created_at":"%s"}\n' "$VERSION" "$(date -u +%Y-%m-%dT%H:%M:%SZ)" > "$OUT/release.json"
echo "==> Release bundle ready in $OUT:"
ls -lh "$OUT"
