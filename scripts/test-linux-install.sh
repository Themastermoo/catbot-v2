#!/usr/bin/env bash
# Scripted verification of the Catbot V2 Linux release tarball and per-user installer.
# Proves install/reinstall/uninstall on a clean user with no Rust toolchain (env -i + shim PATH),
# optional bwrap write-confinement, security/ownership/manifest must-fixes (M1-M6), and
# optional clean ubuntu:24.04 container execution (--container).
#
# Usage:
#   ./scripts/test-linux-install.sh [--container] [path/to/catbot-v2-<ver>-linux-x86_64.tar.gz]
set -euo pipefail

REPO="$(cd "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)"
REAL_HOME="$HOME"
RUN_CONTAINER="${CATBOT_TEST_CONTAINER:-0}"
CONTAINER_IMAGE="${CATBOT_TEST_IMAGE:-ubuntu:24.04}"
MAX_GLIBC="${CATBOT_MAX_GLIBC:-2.39}"
TARBALL=""
BUILT_BY_US=0

for arg in "$@"; do
    case "$arg" in
        --container)
            RUN_CONTAINER=1
            ;;
        -h|--help)
            sed -n '2,8p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'
            exit 0
            ;;
        *)
            if [[ -n "$TARBALL" ]]; then
                echo "ERROR: Unexpected argument: $arg" >&2
                exit 1
            fi
            TARBALL="$arg"
            ;;
    esac
done

PASS_COUNT=0
pass() {
    PASS_COUNT=$((PASS_COUNT + 1))
    printf '  [PASS] %s\n' "$*"
}
fail() {
    printf '  [FAIL] %s\n' "$*" >&2
    exit 1
}

TMP_ROOT="$(mktemp -d)"
trap 'rm -rf "$TMP_ROOT"' EXIT INT TERM

# Work from a directory away from the checkout throughout the test.
cd "$TMP_ROOT"

# Detect optional bwrap write-confinement support.
USE_BWRAP=0
if command -v bwrap >/dev/null 2>&1; then
    if bwrap --ro-bind / / --dev /dev --proc /proc -- /bin/true >/dev/null 2>&1; then
        USE_BWRAP=1
    fi
fi

# Run a command in clean env -i + shim PATH, confined by bwrap (only target_home writable) when available.
run_clean() {
    local target_home="$1"
    shift
    if [[ "$USE_BWRAP" == "1" ]]; then
        bwrap --ro-bind / / --bind "$target_home" "$target_home" --dev /dev --proc /proc -- \
            env -i HOME="$target_home" PATH="$SHIM_BIN" "$@"
    else
        env -i HOME="$target_home" PATH="$SHIM_BIN" "$@"
    fi
}

# Verify CHECKSUMS.txt and release.json next to a tarball.
verify_manifests() {
    local manifest_dir="$1"
    local tar_path="$2"

    [[ -f "$manifest_dir/CHECKSUMS.txt" ]] || fail "CHECKSUMS.txt missing in $manifest_dir"
    (cd "$manifest_dir" && sha256sum -c CHECKSUMS.txt >/dev/null) || fail "CHECKSUMS.txt verification failed"
    pass "CHECKSUMS.txt verified in $(basename "$manifest_dir")"

    [[ -f "$manifest_dir/release.json" ]] || fail "release.json missing in $manifest_dir"
    if command -v python3 >/dev/null 2>&1; then
        python3 - "$manifest_dir/release.json" "$tar_path" <<'PY' || fail "release.json schema/values check failed"
import hashlib, json, os, sys
manifest_path, tar_path = sys.argv[1], sys.argv[2]
with open(manifest_path, "r", encoding="utf-8") as fh:
    data = json.load(fh)
assert isinstance(data.get("version"), str) and data["version"], "missing version"
assert isinstance(data.get("created_at"), str) and data["created_at"], "missing created_at"
files = data.get("files")
assert isinstance(files, list) and len(files) >= 1, "missing files list"
tar_name = os.path.basename(tar_path)
tar_size = os.path.getsize(tar_path)
with open(tar_path, "rb") as fh:
    tar_sha = hashlib.sha256(fh.read()).hexdigest()
matches = [f for f in files if f.get("name") == tar_name]
assert len(matches) == 1, f"expected {tar_name} in release.json files"
assert matches[0]["sha256"] == tar_sha, "sha256 mismatch in release.json"
assert matches[0]["size"] == tar_size, "size mismatch in release.json"
PY
        pass "release.json valid and matches tarball sha256/size"
    fi
}

# Snapshot selected paths in real HOME so we can prove nothing touched the real user account.
snapshot_real_home() {
    local p
    for p in \
        "$REAL_HOME/.local/lib/catbot-v2" \
        "$REAL_HOME/.local/bin/catbot-v2" \
        "$REAL_HOME/.local/bin/catbot-cli" \
        "$REAL_HOME/.local/share/applications/catbot-v2.desktop" \
        "$REAL_HOME/.local/share/icons/hicolor/256x256/apps/catbot-v2.png" \
        "$REAL_HOME/Desktop/Catbot V2.desktop"; do
        if [[ -L "$p" ]]; then
            printf 'L:%s:%s\n' "$p" "$(readlink "$p" || true)"
        elif [[ -f "$p" ]]; then
            printf 'F:%s:%s\n' "$p" "$(sha256sum "$p" | awk '{print $1}')"
        elif [[ -d "$p" ]]; then
            printf 'D:%s:%s\n' "$p" "$(find "$p" -maxdepth 2 -printf '%P:%T@\n' | sort | sha256sum | awk '{print $1}')"
        else
            printf 'A:%s\n' "$p"
        fi
    done
}

REAL_HOME_BEFORE="$(snapshot_real_home)"

# 1. Obtain or build the Linux release tarball.
BUILD_OUT="$TMP_ROOT/release-out"
if [[ -z "$TARBALL" ]]; then
    BUILT_BY_US=1
    echo "==> Building Linux release tarball via scripts/release.sh..."
    CATBOT_RELEASE_OUT="$BUILD_OUT" CATBOT_RELEASE_LINUX_ONLY=1 "$REPO/scripts/release.sh"
    TARBALL="$(find "$BUILD_OUT" -maxdepth 1 -name 'catbot-v2-*-linux-x86_64.tar.gz' | head -1)"
    [[ -f "$TARBALL" ]] || fail "release.sh did not produce a Linux tarball in $BUILD_OUT"
    pass "release.sh produced $(basename "$TARBALL")"
    verify_manifests "$BUILD_OUT" "$TARBALL"

    # Must-fix M6 test (8): stale fake artifact present in same output dir is excluded on rebuild.
    echo "==> M6 test: verifying stale artifacts are excluded on rebuild..."
    STALE_FAKE="$BUILD_OUT/catbot-v2-0.0.0-windows-x86_64.zip"
    printf 'stale-fake-zip\n' > "$STALE_FAKE"
    CATBOT_RELEASE_OUT="$BUILD_OUT" CATBOT_RELEASE_LINUX_ONLY=1 "$REPO/scripts/release.sh"
    [[ ! -e "$STALE_FAKE" && ! -L "$STALE_FAKE" ]] || fail "M6: stale fake zip was left in output dir"
    if grep -Fq "catbot-v2-0.0.0-windows-x86_64.zip" "$BUILD_OUT/CHECKSUMS.txt"; then
        fail "M6: stale fake zip appeared in CHECKSUMS.txt"
    fi
    if grep -Fq "catbot-v2-0.0.0-windows-x86_64.zip" "$BUILD_OUT/release.json"; then
        fail "M6: stale fake zip appeared in release.json"
    fi
    TARBALL="$(find "$BUILD_OUT" -maxdepth 1 -name 'catbot-v2-*-linux-x86_64.tar.gz' | head -1)"
    verify_manifests "$BUILD_OUT" "$TARBALL"
    pass "M6: stale fake catbot-v2-0.0.0-windows-x86_64.zip excluded from CHECKSUMS.txt and release.json"
else
    [[ -f "$TARBALL" ]] || fail "Tarball not found: $TARBALL"
    TARBALL="$(cd "$(dirname -- "$TARBALL")" && pwd)/$(basename -- "$TARBALL")"
    TAR_DIR="$(dirname -- "$TARBALL")"
    if [[ -f "$TAR_DIR/CHECKSUMS.txt" && -f "$TAR_DIR/release.json" ]]; then
        verify_manifests "$TAR_DIR" "$TARBALL"
    fi
fi

# 2. Must-fix M5(a) test (9): tarball metadata has numeric 0/0 owner and no builder username.
USER_NAME="$(id -un)"
TAR_NUM_META="$(tar --numeric-owner -tvzf "$TARBALL")"
if printf '%s\n' "$TAR_NUM_META" | awk '{print $2}' | grep -qv '^0/0$'; then
    fail "M5a: tarball contains non-0/0 numeric owner/group"
fi
TAR_TXT_META="$(tar -tvzf "$TARBALL")"
if printf '%s\n' "$TAR_TXT_META" | grep -iqF -- "$USER_NAME"; then
    fail "M5a: tarball metadata contains builder username ($USER_NAME)"
fi
pass "M5a: tarball metadata shows numeric owner 0/0 and zero occurrences of builder username"

# 3. Build a minimal shim PATH containing only plain bash + coreutils (no cargo, no rustc).
SHIM_BIN="$TMP_ROOT/shim-bin"
mkdir -p "$SHIM_BIN"
for tool in bash sh dirname basename mkdir rm rmdir ls cp mv chmod install mktemp cat grep readlink ln tr sed printf test env id; do
    tool_path="$(command -v "$tool" || true)"
    [[ -n "$tool_path" ]] || fail "Required coreutil missing on host: $tool"
    ln -s "$tool_path" "$SHIM_BIN/$tool"
done

FAKE_HOME_A="$TMP_ROOT/home with desktop"
FAKE_HOME_B="$TMP_ROOT/home without desktop"
mkdir -p "$FAKE_HOME_A/Desktop" "$FAKE_HOME_B"

# Assert cargo and rustc are unreachable in the clean install environment.
if env -i HOME="$FAKE_HOME_A" PATH="$SHIM_BIN" bash -c 'command -v cargo >/dev/null 2>&1'; then
    fail "cargo unexpectedly found in shim PATH"
fi
if env -i HOME="$FAKE_HOME_A" PATH="$SHIM_BIN" bash -c 'command -v rustc >/dev/null 2>&1'; then
    fail "rustc unexpectedly found in shim PATH"
fi
pass "clean environment confirmed: cargo and rustc are absent (bwrap write-confinement: $USE_BWRAP)"

# 4. Unpack into a temp folder whose path contains spaces.
UNPACK_DIR="$TMP_ROOT/unpack folder with spaces"
mkdir -p "$UNPACK_DIR"
tar -xzf "$TARBALL" -C "$UNPACK_DIR"
BUNDLE_DIR="$UNPACK_DIR/catbot-v2-linux-x86_64"
[[ -d "$BUNDLE_DIR" ]] || fail "Expected catbot-v2-linux-x86_64 directory inside tarball"

for req in catbot-v2 catbot-cli catbot-rollback version.json install.sh desktop-common.sh go-back.sh README.txt icons/catbot-v2.svg; do
    [[ -f "$BUNDLE_DIR/$req" ]] || fail "Missing expected file in tarball: $req"
done
for sz in 16 32 48 64 128 256 512; do
    [[ -f "$BUNDLE_DIR/icons/catbot-v2-${sz}.png" ]] || fail "Missing icon in tarball: catbot-v2-${sz}.png"
done
pass "tarball contains binaries, icons, installer, rollback helper, version.json, and README.txt"

# 5. Assert no script or text file in the tarball calls cargo.
while IFS= read -r -d '' f; do
    case "$f" in
        *.png|*.svg|*/catbot-v2|*/catbot-cli|*/catbot-rollback)
            continue
            ;;
    esac
    if grep -Eq '(^|[^[:alnum:]_-])cargo([^[:alnum:]_-]|$)' "$f"; then
        fail "Tarball script/text file references cargo: $f"
    fi
done < <(find "$BUNDLE_DIR" -type f -print0)
pass "tarball scripts and text files contain no call to cargo"

# 6. Verify bundled binaries do not contain real HOME or hostname (case-insensitive).
HOST_NAME="$(hostname)"
for bin in catbot-v2 catbot-cli catbot-rollback; do
    home_hits="$(strings "$BUNDLE_DIR/$bin" | grep -icF -- "$REAL_HOME" || true)"
    [[ "$home_hits" -eq 0 ]] || fail "$bin leaks HOME path ($home_hits hit(s))"
    host_hits="$(strings "$BUNDLE_DIR/$bin" | grep -icF -- "$HOST_NAME" || true)"
    [[ "$host_hits" -eq 0 ]] || fail "$bin leaks hostname ($host_hits hit(s))"
done
pass "tarball binaries contain 0 case-insensitive occurrences of HOME and hostname"

# 7. Must-fix M4 test (10): glibc ceiling check (all shipped Linux ELFs <= 2.39).
version_gt() {
    local v="$1" max="$2"
    [[ "$v" != "$max" ]] && [[ "$(printf '%s\n%s\n' "$max" "$v" | sort -V | tail -n1)" == "$v" ]]
}
for bin in catbot-v2 catbot-cli catbot-rollback; do
    if command -v readelf >/dev/null 2>&1; then
        raw="$(readelf -V "$BUNDLE_DIR/$bin")"
    elif command -v objdump >/dev/null 2>&1; then
        raw="$(objdump -T "$BUNDLE_DIR/$bin")"
    else
        fail "M4: neither readelf nor objdump available for glibc ceiling check"
    fi
    versions="$(printf '%s\n' "$raw" | grep -oE 'GLIBC_[0-9]+\.[0-9]+' | sed 's/^GLIBC_//' | sort -Vu || true)"
    for v in $versions; do
        if version_gt "$v" "$MAX_GLIBC"; then
            fail "M4: $bin requires GLIBC_${v} > ${MAX_GLIBC}"
        fi
    done
done
pass "M4: glibc ceiling check passed (catbot-v2, catbot-cli, catbot-rollback <= GLIBC_${MAX_GLIBC})"

# Record bundle binary hashes and pre-install unpack listing.
BUNDLED_APP_SHA="$(sha256sum "$BUNDLE_DIR/catbot-v2" | awk '{print $1}')"
BUNDLED_CLI_SHA="$(sha256sum "$BUNDLE_DIR/catbot-cli" | awk '{print $1}')"
UNPACK_LIST_BEFORE="$(find "$UNPACK_DIR" -printf '%P\n' | sort)"

# 8. Must-fix M1 test (6): running as root refuses for both install and uninstall.
if command -v fakeroot >/dev/null 2>&1; then
    ROOT_HOME="$TMP_ROOT/root-test-home"
    mkdir -p "$ROOT_HOME"
    if env -i HOME="$ROOT_HOME" PATH="/usr/bin:/bin" fakeroot env PATH="$SHIM_BIN" "$BUNDLE_DIR/install.sh" >/dev/null 2>&1; then
        fail "M1: install.sh succeeded when running as root (via fakeroot)"
    fi
    if env -i HOME="$ROOT_HOME" PATH="/usr/bin:/bin" fakeroot env PATH="$SHIM_BIN" "$BUNDLE_DIR/install.sh" --uninstall >/dev/null 2>&1; then
        fail "M1: install.sh --uninstall succeeded when running as root (via fakeroot)"
    fi
    pass "M1: running as root refused for both install and uninstall (verified via fakeroot)"
else
    echo "  [SKIP] M1 root-refusal check skipped: fakeroot not installed"
fi

# 9. Should-fix S3 test: reject HOME containing a newline.
NL_HOME="$TMP_ROOT/bad"$'\n'"home"
if env -i HOME="$NL_HOME" PATH="$SHIM_BIN" "$BUNDLE_DIR/install.sh" >/dev/null 2>&1; then
    fail "S3: install.sh accepted HOME containing a newline"
fi
pass "S3: install.sh rejected HOME containing a newline"

# 10. Must-fix M1 test (5): uninstall with no install marker refuses and removes nothing.
NO_MARKER_HOME="$TMP_ROOT/no-marker-home"
mkdir -p "$NO_MARKER_HOME/.local/lib/catbot-v2"
printf 'keep-me-no-marker\n' > "$NO_MARKER_HOME/.local/lib/catbot-v2/keep-me"
if run_clean "$NO_MARKER_HOME" "$BUNDLE_DIR/install.sh" --uninstall >/dev/null 2>&1; then
    fail "M1: uninstall succeeded without an install marker"
fi
[[ -f "$NO_MARKER_HOME/.local/lib/catbot-v2/keep-me" ]] || fail "M1: uninstall removed files without install marker"
pass "M1: uninstall with no install marker refused and removed nothing"

# 11. Set up FAKE_HOME_A fixtures for M1 (3), M2 (1), M3 (2), and M1 (4):
# - Data-folder fixtures: catbot_v2.db, VaultCodex/note.md, bots/x/file
DATA_DIR_A="$FAKE_HOME_A/.local/share/catbot-v2"
mkdir -p "$DATA_DIR_A/VaultCodex" "$DATA_DIR_A/bots/x"
DUMMY_DB="$DATA_DIR_A/catbot_v2.db"
DUMMY_NOTE="$DATA_DIR_A/VaultCodex/note.md"
DUMMY_BOT="$DATA_DIR_A/bots/x/file"
printf 'dummy-catbot-v2-sqlite-data-preserve-me\n' > "$DUMMY_DB"
printf '# VaultCodex fixture\nKeep me intact.\n' > "$DUMMY_NOTE"
printf 'bot-workspace-fixture-bytes\n' > "$DUMMY_BOT"
DUMMY_DB_SHA="$(sha256sum "$DUMMY_DB" | awk '{print $1}')"
DUMMY_NOTE_SHA="$(sha256sum "$DUMMY_NOTE" | awk '{print $1}')"
DUMMY_BOT_SHA="$(sha256sum "$DUMMY_BOT" | awk '{print $1}')"

# - M2 symlink attack on BOTH applications/catbot-v2.desktop and Desktop/Catbot V2.desktop
mkdir -p "$FAKE_HOME_A/.local/share/applications"
ln -s "$DUMMY_DB" "$FAKE_HOME_A/.local/share/applications/catbot-v2.desktop"
ln -s "$DUMMY_DB" "$FAKE_HOME_A/Desktop/Catbot V2.desktop"

# - M3 pre-existing regular file at ~/.local/bin/catbot-cli
mkdir -p "$FAKE_HOME_A/.local/bin"
PREEXISTING_CLI="$FAKE_HOME_A/.local/bin/catbot-cli"
printf '#!/bin/sh\necho user-owned-catbot-cli\n' > "$PREEXISTING_CLI"
chmod 755 "$PREEXISTING_CLI"
PREEXISTING_CLI_SHA="$(sha256sum "$PREEXISTING_CLI" | awk '{print $1}')"

assert_data_fixtures_intact() {
    local phase="$1"
    [[ -f "$DUMMY_DB" && "$(sha256sum "$DUMMY_DB" | awk '{print $1}')" == "$DUMMY_DB_SHA" ]] || fail "M1 ($phase): catbot_v2.db changed or missing"
    [[ -f "$DUMMY_NOTE" && "$(sha256sum "$DUMMY_NOTE" | awk '{print $1}')" == "$DUMMY_NOTE_SHA" ]] || fail "M1 ($phase): VaultCodex/note.md changed or missing"
    [[ -f "$DUMMY_BOT" && "$(sha256sum "$DUMMY_BOT" | awk '{print $1}')" == "$DUMMY_BOT_SHA" ]] || fail "M1 ($phase): bots/x/file changed or missing"
}

# 12. Run installer on clean HOME_A (with Desktop, symlink traps, pre-existing bin file, and hostile CATBOT_V2_INSTALL_DIR).
echo "==> Running bundled install.sh in clean env (with Desktop + M1/M2/M3 fixtures)..."
run_clean "$FAKE_HOME_A" env CATBOT_V2_INSTALL_DIR="$DATA_DIR_A" "$BUNDLE_DIR/install.sh"
pass "install.sh exited 0 (with Desktop)"

INSTALL_DIR_A="$FAKE_HOME_A/.local/lib/catbot-v2"
[[ -x "$INSTALL_DIR_A/catbot-v2" ]] || fail "installed catbot-v2 missing or not executable"
[[ -x "$INSTALL_DIR_A/catbot-cli" ]] || fail "installed catbot-cli missing or not executable"
[[ "$(sha256sum "$INSTALL_DIR_A/catbot-v2" | awk '{print $1}')" == "$BUNDLED_APP_SHA" ]] || fail "installed catbot-v2 sha256 mismatch"
[[ "$(sha256sum "$INSTALL_DIR_A/catbot-cli" | awk '{print $1}')" == "$BUNDLED_CLI_SHA" ]] || fail "installed catbot-cli sha256 mismatch"
pass "installed catbot-v2 and catbot-cli exist, are executable, and match bundled sha256"

# Verify M2: symlinks replaced by regular files, catbot_v2.db untouched.
DESKTOP_MENU_A="$FAKE_HOME_A/.local/share/applications/catbot-v2.desktop"
DESKTOP_SHORTCUT_A="$FAKE_HOME_A/Desktop/Catbot V2.desktop"
[[ -f "$DESKTOP_MENU_A" && ! -L "$DESKTOP_MENU_A" ]] || fail "M2: applications/catbot-v2.desktop is not a regular file"
[[ -f "$DESKTOP_SHORTCUT_A" && ! -L "$DESKTOP_SHORTCUT_A" && -x "$DESKTOP_SHORTCUT_A" ]] || fail "M2: Desktop/Catbot V2.desktop is not a regular executable file"
assert_data_fixtures_intact "after install"
pass "M2: symlink at applications/catbot-v2.desktop and Desktop/Catbot V2.desktop did not touch catbot_v2.db"

# Verify M3: pre-existing ~/.local/bin/catbot-cli regular file survived install untouched.
[[ -f "$PREEXISTING_CLI" && ! -L "$PREEXISTING_CLI" && "$(sha256sum "$PREEXISTING_CLI" | awk '{print $1}')" == "$PREEXISTING_CLI_SHA" ]] \
    || fail "M3: pre-existing ~/.local/bin/catbot-cli was overwritten during install"
[[ -L "$FAKE_HOME_A/.local/bin/catbot-v2" && "$(readlink "$FAKE_HOME_A/.local/bin/catbot-v2")" == "$INSTALL_DIR_A/catbot-v2" ]] \
    || fail "M3: ~/.local/bin/catbot-v2 symlink not created properly"

for sz in 16 32 48 64 128 256 512; do
    [[ -f "$FAKE_HOME_A/.local/share/icons/hicolor/${sz}x${sz}/apps/catbot-v2.png" ]] || fail "missing installed icon ${sz}x${sz}"
done
[[ -f "$FAKE_HOME_A/.local/share/icons/hicolor/scalable/apps/catbot-v2.svg" ]] || fail "missing installed scalable SVG icon"
pass "all hicolor icons (16..512 PNG + SVG) installed"

if command -v desktop-file-validate >/dev/null 2>&1; then
    desktop-file-validate "$DESKTOP_MENU_A" || fail "desktop-file-validate failed on $DESKTOP_MENU_A"
    pass "catbot-v2.desktop passed desktop-file-validate"
fi

EXEC_LINE="$(sed -n 's/^Exec=//p' "$DESKTOP_MENU_A" | head -1)"
EXEC_TARGET="${EXEC_LINE#\"}"
EXEC_TARGET="${EXEC_TARGET%\"}"
ICON_TARGET="$(sed -n 's/^Icon=//p' "$DESKTOP_MENU_A" | head -1)"
PATH_TARGET="$(sed -n 's/^Path=//p' "$DESKTOP_MENU_A" | head -1)"
[[ -x "$EXEC_TARGET" && "$EXEC_TARGET" == "$INSTALL_DIR_A/catbot-v2" ]] || fail "Exec target invalid: $EXEC_TARGET"
[[ -f "$ICON_TARGET" && "$ICON_TARGET" == "$FAKE_HOME_A/"* ]] || fail "Icon target missing or outside temp HOME: $ICON_TARGET"
[[ -d "$PATH_TARGET" && "$PATH_TARGET" == "$INSTALL_DIR_A" && "$PATH_TARGET" == "$FAKE_HOME_A/"* ]] || fail "Path target invalid or outside temp HOME: $PATH_TARGET"
grep -qx 'Name=Catbot V2' "$DESKTOP_MENU_A" || fail "Name=Catbot V2 missing in desktop entry"
grep -qx 'StartupWMClass=catbot-v2' "$DESKTOP_MENU_A" || fail "StartupWMClass=catbot-v2 missing in desktop entry"
pass "desktop entry Exec, Icon (inside temp HOME), Path (inside temp HOME), Name, and StartupWMClass verified"

# Confirm nothing was written to the unpack folder during install.
UNPACK_LIST_AFTER="$(find "$UNPACK_DIR" -printf '%P\n' | sort)"
[[ "$UNPACK_LIST_BEFORE" == "$UNPACK_LIST_AFTER" ]] || fail "install.sh wrote files into the unpack folder"

# Run installed catbot-cli from installed location.
run_clean "$FAKE_HOME_A" "$INSTALL_DIR_A/catbot-cli" --version >/dev/null \
    || fail "installed catbot-cli --version failed"
run_clean "$FAKE_HOME_A" "$INSTALL_DIR_A/catbot-cli" --help >/dev/null \
    || fail "installed catbot-cli --help failed"
pass "installed catbot-cli runs (--version and --help)"

# 13. Run installer on clean HOME_B WITHOUT a Desktop folder.
echo "==> Running bundled install.sh in clean env (no Desktop folder)..."
run_clean "$FAKE_HOME_B" "$BUNDLE_DIR/install.sh"
[[ -f "$FAKE_HOME_B/.local/share/applications/catbot-v2.desktop" ]] || fail "menu entry missing (no-Desktop HOME)"
[[ ! -e "$FAKE_HOME_B/Desktop" && ! -L "$FAKE_HOME_B/Desktop" ]] || fail "Desktop folder was unexpectedly created when absent"
pass "Desktop shortcut omitted cleanly when no Desktop folder exists"

# 14. Delete unpack folder and prove installed app does not depend on it.
rm -rf "$UNPACK_DIR"
run_clean "$FAKE_HOME_A" "$INSTALL_DIR_A/catbot-cli" --version >/dev/null \
    || fail "installed catbot-cli failed after deleting unpack folder"
[[ -x "$EXEC_TARGET" && -f "$ICON_TARGET" ]] || fail "desktop targets broken after deleting unpack folder"
pass "installed binaries and desktop targets still work after deleting unpack folder"

# 15. Run installer a second time (idempotency / in-place upgrade).
snapshot_fake_home() {
    local root="$1"
    (
        cd "$root"
        find . -type f -print0 | sort -z | xargs -0 sha256sum
        find . -type l -printf 'L:%p -> %l\n' | sort
    )
}

STATE_BEFORE_REINSTALL="$(snapshot_fake_home "$FAKE_HOME_A")"
UNPACK_DIR_2="$TMP_ROOT/unpack second time"
mkdir -p "$UNPACK_DIR_2"
tar -xzf "$TARBALL" -C "$UNPACK_DIR_2"
echo "==> Running bundled install.sh a second time (reinstall check)..."
run_clean "$FAKE_HOME_A" "$UNPACK_DIR_2/catbot-v2-linux-x86_64/install.sh"
STATE_AFTER_REINSTALL="$(snapshot_fake_home "$FAKE_HOME_A")"
[[ "$STATE_BEFORE_REINSTALL" == "$STATE_AFTER_REINSTALL" ]] || fail "second install changed installed state"
assert_data_fixtures_intact "after reinstall"
pass "second install exited 0 with identical state"

# 16. Uninstall FAKE_HOME_A with hostile CATBOT_V2_INSTALL_DIR=$FAKE_HOME_A/.local (M1 test 4)
#     and verify user-data fixtures (M1 test 3), pre-existing bin file (M3 test 2),
#     dangling-link absence (! -e && ! -L), and KDE cache preservation (M3).
mkdir -p "$FAKE_HOME_A/.cache" "$FAKE_HOME_A/.config/autostart"
KDE_CACHE="$FAKE_HOME_A/.cache/icon-cache.kcache"
printf 'shared-kde-cache\n' > "$KDE_CACHE"
AUTOSTART_A="$FAKE_HOME_A/.config/autostart/catbot-v2.desktop"
printf '[Desktop Entry]\nType=Application\nName=Catbot V2\nExec="%s" --hidden\n' "$INSTALL_DIR_A/catbot-v2" > "$AUTOSTART_A"

echo "==> Running install.sh --uninstall (with hostile CATBOT_V2_INSTALL_DIR)..."
run_clean "$FAKE_HOME_A" env CATBOT_V2_INSTALL_DIR="$FAKE_HOME_A/.local" "$INSTALL_DIR_A/install.sh" --uninstall

[[ ! -e "$INSTALL_DIR_A" && ! -L "$INSTALL_DIR_A" ]] || fail "install directory still exists after uninstall"
[[ ! -e "$FAKE_HOME_A/.local/bin/catbot-v2" && ! -L "$FAKE_HOME_A/.local/bin/catbot-v2" ]] || fail "bin symlink catbot-v2 still exists after uninstall"
[[ ! -e "$DESKTOP_MENU_A" && ! -L "$DESKTOP_MENU_A" ]] || fail "menu entry still exists after uninstall"
[[ ! -e "$DESKTOP_SHORTCUT_A" && ! -L "$DESKTOP_SHORTCUT_A" ]] || fail "Desktop shortcut still exists after uninstall"
[[ ! -e "$AUTOSTART_A" && ! -L "$AUTOSTART_A" ]] || fail "matching autostart entry still exists after uninstall"
for sz in 16 32 48 64 128 256 512; do
    p="$FAKE_HOME_A/.local/share/icons/hicolor/${sz}x${sz}/apps/catbot-v2.png"
    [[ ! -e "$p" && ! -L "$p" ]] || fail "icon ${sz}x${sz} left after uninstall"
done
[[ ! -e "$FAKE_HOME_A/.local/share/icons/hicolor/scalable/apps/catbot-v2.svg" && ! -L "$FAKE_HOME_A/.local/share/icons/hicolor/scalable/apps/catbot-v2.svg" ]] \
    || fail "SVG icon left after uninstall"
[[ -f "$KDE_CACHE" ]] || fail "M3: shared KDE icon-cache.kcache was deleted on uninstall"
assert_data_fixtures_intact "after uninstall"
pass "M1: data-folder fixtures (catbot_v2.db, VaultCodex/note.md, bots/x/file) byte-identical across install, reinstall, uninstall"
pass "M1: CATBOT_V2_INSTALL_DIR override ignored (data folder and ~/.local untouched)"

[[ -f "$PREEXISTING_CLI" && ! -L "$PREEXISTING_CLI" && "$(sha256sum "$PREEXISTING_CLI" | awk '{print $1}')" == "$PREEXISTING_CLI_SHA" ]] \
    || fail "M3: pre-existing ~/.local/bin/catbot-cli was removed or altered on uninstall"
pass "M3: pre-existing regular file at ~/.local/bin/catbot-cli survives install and uninstall unchanged"

# 17. Must-fix M3 test (7): uninstall leaves foreign X-CatbotV2-Installed-By menu/Desktop/icons
#     and comment-only autostart untouched.
FOREIGN_MENU="$FAKE_HOME_B/.local/share/applications/catbot-v2.desktop"
FOREIGN_AUTOSTART="$FAKE_HOME_B/.config/autostart/catbot-v2.desktop"
mkdir -p "$FAKE_HOME_B/.config/autostart"
cat > "$FOREIGN_MENU" <<'EOF'
[Desktop Entry]
Type=Application
Name=Catbot V2
Exec="/some/source/checkout/target/release/catbot-v2"
X-CatbotV2-Installed-By=/some/source/checkout/scripts/install-app.sh
EOF
cat > "$FOREIGN_AUTOSTART" <<EOF
[Desktop Entry]
Type=Application
Name=Catbot V2
# Previously looked at $FAKE_HOME_B/.local/lib/catbot-v2/catbot-v2
Exec="/some/source/checkout/target/release/catbot-v2" --hidden
EOF
FOREIGN_MENU_SHA="$(sha256sum "$FOREIGN_MENU" | awk '{print $1}')"
FOREIGN_AUTOSTART_SHA="$(sha256sum "$FOREIGN_AUTOSTART" | awk '{print $1}')"

run_clean "$FAKE_HOME_B" "$UNPACK_DIR_2/catbot-v2-linux-x86_64/install.sh" --uninstall
[[ ! -e "$FAKE_HOME_B/.local/lib/catbot-v2" && ! -L "$FAKE_HOME_B/.local/lib/catbot-v2" ]] \
    || fail "FAKE_HOME_B install dir remained after uninstall"
[[ -f "$FOREIGN_MENU" && "$(sha256sum "$FOREIGN_MENU" | awk '{print $1}')" == "$FOREIGN_MENU_SHA" ]] \
    || fail "M3: foreign menu entry was removed or modified"
[[ -f "$FAKE_HOME_B/.local/share/icons/hicolor/256x256/apps/catbot-v2.png" ]] \
    || fail "M3: icons were removed despite foreign menu entry"
[[ -f "$FOREIGN_AUTOSTART" && "$(sha256sum "$FOREIGN_AUTOSTART" | awk '{print $1}')" == "$FOREIGN_AUTOSTART_SHA" ]] \
    || fail "M3: autostart entry with path only in comment was removed"
pass "M3: uninstall leaves foreign X-CatbotV2-Installed-By menu/icons and comment-only autostart untouched"

# 18. Confirm real HOME was untouched.
REAL_HOME_AFTER="$(snapshot_real_home)"
[[ "$REAL_HOME_BEFORE" == "$REAL_HOME_AFTER" ]] || fail "real HOME was modified during test!"
pass "real HOME untouched"

# 19. Optional container mode (clean ubuntu:24.04 as a new non-root user).
if [[ "$RUN_CONTAINER" == "1" ]]; then
    RUNTIME=""
    if command -v podman >/dev/null 2>&1 && podman info >/dev/null 2>&1; then
        RUNTIME="podman"
    elif command -v docker >/dev/null 2>&1 && docker info >/dev/null 2>&1; then
        RUNTIME="docker"
    fi

    if [[ -z "$RUNTIME" ]]; then
        echo "  [SKIP] Container check skipped: neither podman nor docker is available."
    else
        if ! "$RUNTIME" image inspect "$CONTAINER_IMAGE" >/dev/null 2>&1; then
            echo "==> Container image $CONTAINER_IMAGE not found locally; pulling via $RUNTIME..."
            "$RUNTIME" pull "$CONTAINER_IMAGE"
        fi
        echo "==> Running container check in $CONTAINER_IMAGE via $RUNTIME..."
        "$RUNTIME" run --rm \
            -v "$TARBALL:/mnt/catbot-v2.tar.gz:ro" \
            "$CONTAINER_IMAGE" \
            bash -euo pipefail -c '
                useradd -m -s /bin/bash tester
                # Root refusal check inside container.
                mkdir -p /tmp/root-unpack
                tar -xzf /mnt/catbot-v2.tar.gz -C /tmp/root-unpack
                if /tmp/root-unpack/catbot-v2-linux-x86_64/install.sh >/dev/null 2>&1; then
                    echo "install.sh unexpectedly succeeded as root in container" >&2
                    exit 1
                fi
                rm -rf /tmp/root-unpack

                su - tester -s /bin/bash <<'"'"'EOSU'"'"'
set -euo pipefail
cd /tmp
if command -v cargo >/dev/null 2>&1; then
    echo "cargo unexpectedly present in container" >&2
    exit 1
fi
mkdir -p "$HOME/Desktop" "$HOME/.local/share/catbot-v2/VaultCodex" "$HOME/.local/share/catbot-v2/bots/x" "$HOME/.local/share/applications" "$HOME/.local/bin"
printf "container-db-check\n" > "$HOME/.local/share/catbot-v2/catbot_v2.db"
printf "container-vault-check\n" > "$HOME/.local/share/catbot-v2/VaultCodex/note.md"
printf "container-bot-check\n" > "$HOME/.local/share/catbot-v2/bots/x/file"
db_sha="$(sha256sum "$HOME/.local/share/catbot-v2/catbot_v2.db" | awk "{print \$1}")"
note_sha="$(sha256sum "$HOME/.local/share/catbot-v2/VaultCodex/note.md" | awk "{print \$1}")"
bot_sha="$(sha256sum "$HOME/.local/share/catbot-v2/bots/x/file" | awk "{print \$1}")"

# Symlink trap + pre-existing ~/.local/bin/catbot-cli file
ln -s "$HOME/.local/share/catbot-v2/catbot_v2.db" "$HOME/.local/share/applications/catbot-v2.desktop"
ln -s "$HOME/.local/share/catbot-v2/catbot_v2.db" "$HOME/Desktop/Catbot V2.desktop"
printf "preexisting-cli\n" > "$HOME/.local/bin/catbot-cli"
cli_sha="$(sha256sum "$HOME/.local/bin/catbot-cli" | awk "{print \$1}")"

unpack="$HOME/unpack dir"
mkdir -p "$unpack"
tar -xzf /mnt/catbot-v2.tar.gz -C "$unpack"
out="$("$unpack/catbot-v2-linux-x86_64/install.sh")"
printf "%s\n" "$out"
printf "%s\n" "$out" | grep -Fq "sudo apt install libwebkit2gtk-4.1-0"

test ! -L "$HOME/.local/share/applications/catbot-v2.desktop"
test ! -L "$HOME/Desktop/Catbot V2.desktop"
test -x "$HOME/Desktop/Catbot V2.desktop"
rm -rf "$unpack"

"$HOME/.local/lib/catbot-v2/catbot-cli" --version
"$HOME/.local/lib/catbot-v2/catbot-cli" --help >/dev/null

# Reinstall from a second unpack
unpack2="$HOME/unpack dir 2"
mkdir -p "$unpack2"
tar -xzf /mnt/catbot-v2.tar.gz -C "$unpack2"
"$unpack2/catbot-v2-linux-x86_64/install.sh" >/dev/null
rm -rf "$unpack2"

# Uninstall and verify cleanup + data preservation
"$HOME/.local/lib/catbot-v2/install.sh" --uninstall
test ! -e "$HOME/.local/lib/catbot-v2" && test ! -L "$HOME/.local/lib/catbot-v2"
test ! -e "$HOME/.local/bin/catbot-v2" && test ! -L "$HOME/.local/bin/catbot-v2"
test ! -e "$HOME/.local/share/applications/catbot-v2.desktop" && test ! -L "$HOME/.local/share/applications/catbot-v2.desktop"
test ! -e "$HOME/Desktop/Catbot V2.desktop" && test ! -L "$HOME/Desktop/Catbot V2.desktop"
test "$(sha256sum "$HOME/.local/bin/catbot-cli" | awk "{print \$1}")" = "$cli_sha"
test "$(sha256sum "$HOME/.local/share/catbot-v2/catbot_v2.db" | awk "{print \$1}")" = "$db_sha"
test "$(sha256sum "$HOME/.local/share/catbot-v2/VaultCodex/note.md" | awk "{print \$1}")" = "$note_sha"
test "$(sha256sum "$HOME/.local/share/catbot-v2/bots/x/file" | awk "{print \$1}")" = "$bot_sha"
EOSU
            '
        pass "clean $CONTAINER_IMAGE container check passed (root refusal, symlink trap, WebKitGTK hint, catbot-cli --version, reinstall, uninstall)"
    fi
fi

echo "==> All $PASS_COUNT Linux installer checks passed!"
