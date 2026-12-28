#!/usr/bin/env bash
# Builds Catbot V2 release artifacts into dist/ with SHA-256 checksums, release.json,
# path-remapped binaries, and a personal-data leak check across every release file.
set -euo pipefail

cd "$(dirname "$0")/.."
REPO="$(pwd)"
VERSION="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)"
OUT="${CATBOT_RELEASE_OUT:-$REPO/dist/v$VERSION}"
mkdir -p "$OUT"

# Remap local build paths so release binaries do not leak $HOME or the checkout path.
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

echo "==> Building Linux release binaries (--release --offline, path-remapped)..."
CARGO_NET_OFFLINE="${CARGO_NET_OFFLINE:-true}" \
  CARGO_ENCODED_RUSTFLAGS="$ENCODED_RUSTFLAGS" \
  CFLAGS="$BUILD_CFLAGS" \
  CXXFLAGS="$BUILD_CXXFLAGS" \
  cargo build --release --offline -p catbot-app -p catbot-cli -p update-manager

STAGE="$OUT/catbot-v2-linux-x86_64"
rm -rf "$STAGE"
mkdir -p "$STAGE/icons"
cp target/release/catbot-v2 "$STAGE/catbot-v2"
cp target/release/catbot "$STAGE/catbot-cli"
cp target/release/catbot-rollback "$STAGE/catbot-rollback"
for sz in 16 32 48 64 128 256 512; do
  cp "crates/catbot-app/assets/icon/catbot-v2-${sz}.png" "$STAGE/icons/"
done
cp "crates/catbot-app/assets/icon/catbot-v2.svg" "$STAGE/icons/"
install -m 755 scripts/linux/install.sh "$STAGE/install.sh"
install -m 644 scripts/linux/desktop-common.sh "$STAGE/desktop-common.sh"
install -m 755 scripts/linux/go-back.sh "$STAGE/go-back.sh"
install -m 644 scripts/linux/README.txt "$STAGE/README.txt"
printf '{"version":"%s","platform":"linux-x86_64"}\n' "$VERSION" > "$STAGE/version.json"

tar -C "$OUT" -czf "$OUT/catbot-v2-$VERSION-linux-x86_64.tar.gz" catbot-v2-linux-x86_64
rm -rf "$STAGE"

if [[ "${CATBOT_RELEASE_LINUX_ONLY:-0}" != "1" ]]; then
  if [[ -f "$REPO/dist/catbot-v2-windows.zip" ]]; then
    cp "$REPO/dist/catbot-v2-windows.zip" "$OUT/catbot-v2-$VERSION-windows-x86_64.zip"
  fi
  if [[ -f "$REPO/dist/catbot-v2.apk" ]]; then
    cp "$REPO/dist/catbot-v2.apk" "$OUT/catbot-v2-$VERSION-android.apk"
  fi
fi

(cd "$OUT" && sha256sum catbot-v2-* > CHECKSUMS.txt)

CREATED_AT="$(date -u +%Y-%m-%dT%H:%M:%SZ)"
{
  printf '{\n'
  printf '  "version": "%s",\n' "$VERSION"
  printf '  "created_at": "%s",\n' "$CREATED_AT"
  printf '  "files": [\n'
  first=1
  for f in "$OUT"/catbot-v2-*; do
    [[ -f "$f" ]] || continue
    name="$(basename "$f")"
    sha="$(sha256sum "$f" | awk '{print $1}')"
    size="$(stat -c%s "$f")"
    if [[ "$first" -eq 0 ]]; then
      printf ',\n'
    fi
    first=0
    printf '    {"name": "%s", "sha256": "%s", "size": %s}' "$name" "$sha" "$size"
  done
  printf '\n  ]\n}\n'
} > "$OUT/release.json"

# Verify no release artifact leaks $HOME or the local hostname.
if ! command -v strings >/dev/null 2>&1; then
  echo "ERROR: strings (binutils) is required to check release files for personal data." >&2
  exit 1
fi
HOST_NAME="$(hostname 2>/dev/null || true)"
SCAN_TMP="$(mktemp -d)"
trap 'rm -rf "$SCAN_TMP"' EXIT
LEAK_FOUND=0

scan_file() {
  local label="$1"
  local file="$2"
  local count

  if [[ -n "${HOME:-}" ]]; then
    count="$( (strings "$file" 2>/dev/null; strings -el "$file" 2>/dev/null) | grep -cF -- "$HOME" || true )"
    if [[ "$count" -gt 0 ]]; then
      echo "ERROR: Personal-data leak ($count occurrence(s) of HOME path) in $label" >&2
      LEAK_FOUND=1
    fi
  fi

  if [[ -n "$HOST_NAME" ]]; then
    count="$( (strings "$file" 2>/dev/null; strings -el "$file" 2>/dev/null) | grep -cF -- "$HOST_NAME" || true )"
    if [[ "$count" -gt 0 ]]; then
      echo "ERROR: Personal-data leak ($count occurrence(s) of hostname) in $label" >&2
      LEAK_FOUND=1
    fi
  fi
}

scan_dir() {
  local archive_label="$1"
  local dir="$2"
  local rel f
  while IFS= read -r -d '' f; do
    rel="${f#"$dir"/}"
    scan_file "${archive_label}:${rel}" "$f"
  done < <(find "$dir" -type f -print0)
}

echo "==> Checking release artifacts for personal data leaks..."
for artifact in "$OUT"/*; do
  [[ -f "$artifact" ]] || continue
  base="$(basename "$artifact")"
  case "$base" in
    *.tar.gz)
      unpack="$SCAN_TMP/$base.d"
      mkdir -p "$unpack"
      tar -xzf "$artifact" -C "$unpack"
      scan_dir "$base" "$unpack"
      ;;
    *.zip|*.apk)
      if ! command -v unzip >/dev/null 2>&1; then
        echo "ERROR: unzip is required to scan $base for personal data." >&2
        exit 1
      fi
      unpack="$SCAN_TMP/$base.d"
      mkdir -p "$unpack"
      unzip -q "$artifact" -d "$unpack"
      scan_dir "$base" "$unpack"
      ;;
    *)
      scan_file "$base" "$artifact"
      ;;
  esac
done

if [[ "$LEAK_FOUND" -ne 0 ]]; then
  echo "ERROR: Release check failed due to personal data in release files." >&2
  exit 1
fi

echo "==> Release bundle ready in $OUT:"
ls -lh "$OUT"
