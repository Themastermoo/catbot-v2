#!/usr/bin/env bash
# Builds Catbot V2 release artifacts into dist/ with SHA-256 checksums, release.json,
# Ubuntu 24.04 glibc <= 2.39 binaries, numeric 0/0 tar ownership, sidecar provenance checks,
# and a fail-closed personal-data leak scan across metadata and contents.
set -euo pipefail

cd "$(dirname -- "$0")/.."
REPO="$(pwd)"
VERSION="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)"
if [[ -z "$VERSION" ]]; then
  echo "ERROR: Could not parse workspace version from Cargo.toml." >&2
  exit 1
fi
GIT_COMMIT="$(git rev-parse HEAD 2>/dev/null || true)"
OUT="${CATBOT_RELEASE_OUT:-$REPO/dist/v$VERSION}"
MAX_GLIBC="${CATBOT_MAX_GLIBC:-2.39}"

WORK_ROOT="$(mktemp -d)"
trap 'rm -rf "$WORK_ROOT"' EXIT INT TERM
WORK_OUT="$WORK_ROOT/out"
STAGE_ROOT="$WORK_ROOT/stage"
SCAN_TMP="$WORK_ROOT/scan"
mkdir -p "$WORK_OUT" "$STAGE_ROOT" "$SCAN_TMP"

# 1. Build Linux release binaries (Ubuntu 24.04 container by default; native escape hatch for dev only).
LINUX_BIN_DIR="$WORK_ROOT/linux-bins"
if [[ "${CATBOT_RELEASE_NATIVE_BUILD:-0}" == "1" ]]; then
  echo "WARNING: CATBOT_RELEASE_NATIVE_BUILD=1 is set — building natively on host instead of Ubuntu 24.04 container!" >&2
  echo "WARNING: Native binaries may exceed the glibc $MAX_GLIBC ceiling and fail the release gate." >&2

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

  CARGO_NET_OFFLINE="${CARGO_NET_OFFLINE:-true}" \
    CARGO_ENCODED_RUSTFLAGS="$ENCODED_RUSTFLAGS" \
    CFLAGS="$BUILD_CFLAGS" \
    CXXFLAGS="$BUILD_CXXFLAGS" \
    cargo build --release --offline -p catbot-app -p catbot-cli -p update-manager

  mkdir -p "$LINUX_BIN_DIR"
  cp target/release/catbot-v2 "$LINUX_BIN_DIR/catbot-v2"
  cp target/release/catbot "$LINUX_BIN_DIR/catbot"
  cp target/release/catbot-rollback "$LINUX_BIN_DIR/catbot-rollback"
else
  "$REPO/scripts/build-linux-release.sh" "$LINUX_BIN_DIR"
fi

# 2. Gate: verify every shipped Linux ELF binary stays within the glibc <= 2.39 ceiling.
version_gt() {
  local v="$1"
  local max="$2"
  [[ "$v" != "$max" ]] && [[ "$(printf '%s\n%s\n' "$max" "$v" | sort -V | tail -n1)" == "$v" ]]
}

check_elf_glibc() {
  local bin="$1"
  local label="$2"
  local raw=""
  if command -v readelf >/dev/null 2>&1; then
    raw="$(readelf -V "$bin")"
  elif command -v objdump >/dev/null 2>&1; then
    raw="$(objdump -T "$bin")"
  else
    echo "ERROR: Neither readelf nor objdump is available; cannot verify glibc ceiling." >&2
    exit 1
  fi

  local versions max_found="" v
  versions="$(printf '%s\n' "$raw" | grep -oE 'GLIBC_[0-9]+\.[0-9]+' | sed 's/^GLIBC_//' | sort -Vu || true)"
  if [[ -n "$versions" ]]; then
    max_found="$(printf '%s\n' "$versions" | tail -n1)"
  else
    max_found="none"
  fi
  echo "    glibc check: $label -> max GLIBC_${max_found} (ceiling ${MAX_GLIBC})"
  for v in $versions; do
    if version_gt "$v" "$MAX_GLIBC"; then
      echo "ERROR: $label requires GLIBC_${v}, exceeding the ${MAX_GLIBC} ceiling." >&2
      exit 1
    fi
  done
}

echo "==> Checking Linux ELF glibc ceiling (<= GLIBC_${MAX_GLIBC})..."
check_elf_glibc "$LINUX_BIN_DIR/catbot-v2" "catbot-v2"
check_elf_glibc "$LINUX_BIN_DIR/catbot" "catbot-cli"
check_elf_glibc "$LINUX_BIN_DIR/catbot-rollback" "catbot-rollback"

# 3. Stage Linux bundle and build deterministic tarball with numeric 0/0 ownership.
STAGE="$STAGE_ROOT/catbot-v2-linux-x86_64"
mkdir -p "$STAGE/icons"
install -m 755 "$LINUX_BIN_DIR/catbot-v2" "$STAGE/catbot-v2"
install -m 755 "$LINUX_BIN_DIR/catbot" "$STAGE/catbot-cli"
install -m 755 "$LINUX_BIN_DIR/catbot-rollback" "$STAGE/catbot-rollback"
for sz in 16 32 48 64 128 256 512; do
  install -m 644 "crates/catbot-app/assets/icon/catbot-v2-${sz}.png" "$STAGE/icons/catbot-v2-${sz}.png"
done
install -m 644 "crates/catbot-app/assets/icon/catbot-v2.svg" "$STAGE/icons/catbot-v2.svg"
install -m 755 scripts/linux/install.sh "$STAGE/install.sh"
install -m 644 scripts/linux/desktop-common.sh "$STAGE/desktop-common.sh"
install -m 755 scripts/linux/go-back.sh "$STAGE/go-back.sh"
install -m 644 scripts/linux/README.txt "$STAGE/README.txt"
printf '{"version":"%s","platform":"linux-x86_64"}\n' "$VERSION" > "$STAGE/version.json"

LINUX_TARBALL="catbot-v2-$VERSION-linux-x86_64.tar.gz"
tar -C "$STAGE_ROOT" \
  --sort=name \
  --owner=0 --group=0 --numeric-owner \
  -czf "$WORK_OUT/$LINUX_TARBALL" \
  catbot-v2-linux-x86_64

# 4. Collect explicit list of artifacts for THIS release run, verifying provenance sidecars.
SHIPPED_FILES=("$LINUX_TARBALL")

verify_sidecar() {
  local artifact="$1"
  local kind="$2"
  local sidecar="${artifact}.build.json"
  if [[ ! -f "$sidecar" ]]; then
    echo "ERROR: Missing provenance sidecar for $artifact ($sidecar). Rebuild $kind for v$VERSION ($GIT_COMMIT)." >&2
    exit 1
  fi
  local sc_ver sc_commit
  sc_ver="$(sed -n 's/.*"version"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' "$sidecar" | head -1)"
  sc_commit="$(sed -n 's/.*"git_commit"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' "$sidecar" | head -1)"
  if [[ "$sc_ver" != "$VERSION" ]]; then
    echo "ERROR: Stale $kind artifact $artifact: sidecar version '$sc_ver' != '$VERSION'." >&2
    exit 1
  fi
  if [[ -n "$GIT_COMMIT" && "$sc_commit" != "$GIT_COMMIT" ]]; then
    echo "ERROR: Stale $kind artifact $artifact: sidecar commit '$sc_commit' != '$GIT_COMMIT'." >&2
    exit 1
  fi
  if [[ "$kind" == "windows" ]]; then
    if ! command -v unzip >/dev/null 2>&1; then
      echo "ERROR: unzip is required to verify $artifact." >&2
      exit 1
    fi
    local inner_ver
    inner_ver="$(unzip -p "$artifact" catbot-v2-windows/app/version.json 2>/dev/null \
      | sed -n 's/.*"version"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' | head -1)"
    if [[ "$inner_ver" != "$VERSION" ]]; then
      echo "ERROR: Windows zip inner version.json ('$inner_ver') != '$VERSION'." >&2
      exit 1
    fi
  fi
}

if [[ "${CATBOT_RELEASE_LINUX_ONLY:-0}" != "1" ]]; then
  if [[ -f "$REPO/dist/catbot-v2-windows.zip" ]]; then
    verify_sidecar "$REPO/dist/catbot-v2-windows.zip" "windows"
    WIN_ARTIFACT="catbot-v2-$VERSION-windows-x86_64.zip"
    cp "$REPO/dist/catbot-v2-windows.zip" "$WORK_OUT/$WIN_ARTIFACT"
    SHIPPED_FILES+=("$WIN_ARTIFACT")
  fi
  if [[ -f "$REPO/dist/catbot-v2.apk" ]]; then
    verify_sidecar "$REPO/dist/catbot-v2.apk" "android"
    APK_ARTIFACT="catbot-v2-$VERSION-android.apk"
    cp "$REPO/dist/catbot-v2.apk" "$WORK_OUT/$APK_ARTIFACT"
    SHIPPED_FILES+=("$APK_ARTIFACT")
  fi
fi

# 5. Generate CHECKSUMS.txt and release.json strictly from SHIPPED_FILES.
(cd "$WORK_OUT" && sha256sum -- "${SHIPPED_FILES[@]}" > CHECKSUMS.txt)

CREATED_AT="$(date -u +%Y-%m-%dT%H:%M:%SZ)"
{
  printf '{\n'
  printf '  "version": "%s",\n' "$VERSION"
  printf '  "created_at": "%s",\n' "$CREATED_AT"
  printf '  "files": [\n'
  first=1
  for name in "${SHIPPED_FILES[@]}"; do
    f="$WORK_OUT/$name"
    sha="$(sha256sum "$f" | awk '{print $1}')"
    size="$(stat -c%s "$f")"
    if [[ "$first" -eq 0 ]]; then
      printf ',\n'
    fi
    first=0
    printf '    {"name": "%s", "sha256": "%s", "size": %s}' "$name" "$sha" "$size"
  done
  printf '\n  ]\n}\n'
} > "$WORK_OUT/release.json"

# 6. Gate: fail-closed personal-data leak scan (metadata + extracted contents + 1-level nested archives).
if ! command -v strings >/dev/null 2>&1; then
  echo "ERROR: strings (binutils) is required to check release files for personal data." >&2
  exit 1
fi
if ! strings --version >/dev/null 2>&1; then
  echo "ERROR: strings failed to execute." >&2
  exit 1
fi
HOST_NAME="$(hostname)" || { echo "ERROR: hostname command failed." >&2; exit 1; }
USER_NAME="$(id -un)" || { echo "ERROR: id -un command failed." >&2; exit 1; }
if [[ -z "${HOME:-}" || -z "$HOST_NAME" || -z "$USER_NAME" ]]; then
  echo "ERROR: HOME, hostname, and user name must all be non-empty for leak scanning." >&2
  exit 1
fi

LEAK_FOUND=0
SCAN_SEQ=0

scan_metadata() {
  local label="$1"
  local meta="$2"
  local count

  count="$(printf '%s\n' "$meta" | grep -icF -- "$HOME" || true)"
  if [[ "$count" -gt 0 ]]; then
    echo "ERROR: Personal-data leak ($count HOME hit(s)) in archive metadata of $label" >&2
    LEAK_FOUND=1
  fi
  count="$(printf '%s\n' "$meta" | grep -icF -- "$HOST_NAME" || true)"
  if [[ "$count" -gt 0 ]]; then
    echo "ERROR: Personal-data leak ($count hostname hit(s)) in archive metadata of $label" >&2
    LEAK_FOUND=1
  fi
  count="$(printf '%s\n' "$meta" | grep -icF -- "$USER_NAME" || true)"
  if [[ "$count" -gt 0 ]]; then
    echo "ERROR: Personal-data leak ($count user-name hit(s)) in archive metadata of $label" >&2
    LEAK_FOUND=1
  fi
}

scan_file() {
  local label="$1"
  local file="$2"
  local s1="$SCAN_TMP/strings_ascii"
  local s2="$SCAN_TMP/strings_utf16"
  local count

  if ! strings "$file" > "$s1"; then
    echo "ERROR: strings failed on $label" >&2
    exit 1
  fi
  if ! strings -el "$file" > "$s2"; then
    echo "ERROR: strings -el failed on $label" >&2
    exit 1
  fi

  count="$(cat "$s1" "$s2" | grep -icF -- "$HOME" || true)"
  if [[ "$count" -gt 0 ]]; then
    echo "ERROR: Personal-data leak ($count case-insensitive HOME hit(s)) in $label" >&2
    LEAK_FOUND=1
  fi
  count="$(cat "$s1" "$s2" | grep -icF -- "$HOST_NAME" || true)"
  if [[ "$count" -gt 0 ]]; then
    echo "ERROR: Personal-data leak ($count case-insensitive hostname hit(s)) in $label" >&2
    LEAK_FOUND=1
  fi
}

scan_archive() {
  local label="$1"
  local archive="$2"
  local depth="$3"
  local unpack meta num_meta f rel

  SCAN_SEQ=$((SCAN_SEQ + 1))
  unpack="$SCAN_TMP/unpack_${SCAN_SEQ}"
  mkdir -p "$unpack"

  case "$archive" in
    *.tar.gz|*.tgz)
      meta="$(tar -tvzf "$archive")" || { echo "ERROR: tar -tvzf failed on $label" >&2; exit 1; }
      scan_metadata "$label" "$meta"
      if [[ "$depth" -eq 0 ]]; then
        num_meta="$(tar --numeric-owner -tvzf "$archive")" || { echo "ERROR: tar --numeric-owner failed on $label" >&2; exit 1; }
        if printf '%s\n' "$num_meta" | awk '{print $2}' | grep -qv '^0/0$'; then
          echo "ERROR: Non-zero owner/group found in tarball metadata of $label" >&2
          LEAK_FOUND=1
        fi
      fi
      tar -xzf "$archive" -C "$unpack" || { echo "ERROR: tar -xzf failed on $label" >&2; exit 1; }
      ;;
    *.zip|*.apk)
      if ! command -v unzip >/dev/null 2>&1; then
        echo "ERROR: unzip is required to scan $label for personal data." >&2
        exit 1
      fi
      meta="$(unzip -Z "$archive")" || { echo "ERROR: unzip -Z failed on $label" >&2; exit 1; }
      scan_metadata "$label" "$meta"
      unzip -q "$archive" -d "$unpack" || { echo "ERROR: unzip failed on $label" >&2; exit 1; }
      ;;
    *)
      scan_file "$label" "$archive"
      return
      ;;
  esac

  while IFS= read -r -d '' f; do
    rel="${f#"$unpack"/}"
    scan_file "${label}:${rel}" "$f"
    if [[ "$depth" -eq 0 ]]; then
      case "$f" in
        *.tar.gz|*.tgz|*.zip|*.apk)
          scan_archive "${label}:${rel}" "$f" 1
          ;;
      esac
    fi
  done < <(find "$unpack" -type f -print0)
}

echo "==> Checking release artifacts for personal data leaks..."
for name in "${SHIPPED_FILES[@]}" CHECKSUMS.txt release.json; do
  scan_archive "$name" "$WORK_OUT/$name" 0
done

if [[ "$LEAK_FOUND" -ne 0 ]]; then
  echo "ERROR: Release check failed due to personal data or ownership issues in release files." >&2
  exit 1
fi

# 7. Publish into $OUT cleanly: clear only prior release files/manifests, never rm -rf $OUT.
mkdir -p "$OUT"
shopt -s nullglob
for old in "$OUT"/catbot-v2-* "$OUT/CHECKSUMS.txt" "$OUT/release.json"; do
  if [[ -f "$old" || -L "$old" ]]; then
    rm -f -- "$old"
  fi
done
shopt -u nullglob

for name in "${SHIPPED_FILES[@]}" CHECKSUMS.txt release.json; do
  mv -fT -- "$WORK_OUT/$name" "$OUT/$name"
done

echo "==> Release bundle ready in $OUT:"
ls -lh "$OUT"
