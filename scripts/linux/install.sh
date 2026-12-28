#!/usr/bin/env bash
# Installs (or uninstalls) Catbot V2 for the current user from a downloaded Linux release bundle.
# Needs no Rust toolchain, no sudo, and no network access.
set -euo pipefail

if [[ "${EUID:-$(id -u)}" -eq 0 ]]; then
    echo "ERROR: Do not run install.sh as root. Run it as your normal user account." >&2
    exit 1
fi

if [[ -z "${HOME:-}" ]]; then
    echo "ERROR: HOME is not set." >&2
    exit 1
fi

SCRIPT_DIR="$(cd "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
HELPER="$SCRIPT_DIR/desktop-common.sh"
if [[ ! -f "$HELPER" ]]; then
    echo "ERROR: Missing helper script: $HELPER" >&2
    exit 1
fi
# shellcheck source=desktop-common.sh
source "$HELPER"
trap 'catbot_cleanup_tmp_files' EXIT INT TERM

# Fixed per-user install location; intentionally not overridable via env vars.
INSTALL_DIR="$HOME/.local/lib/catbot-v2"
INSTALL_MARKER="$INSTALL_DIR/.catbot-v2-installed"
BIN_DIR="$HOME/.local/bin"
DEFAULT_DATA_DIR="$HOME/.local/share/catbot-v2"
CUSTOM_DATA_DIR="${CATBOT_V2_HOME:-}"
DATA_HOME="${XDG_DATA_HOME:-$HOME/.local/share}"
CONFIG_HOME="${XDG_CONFIG_HOME:-$HOME/.config}"
ICON_BASE="$DATA_HOME/icons/hicolor"
APP_DIR="$DATA_HOME/applications"
DESKTOP_DIR="$(catbot_desktop_dir)"

# Known files installed by this script (uninstall removes only these by name, never rm -rf).
CATBOT_REQUIRED_BUNDLE_FILES=(catbot-v2 catbot-cli version.json desktop-common.sh install.sh)
CATBOT_OPTIONAL_BUNDLE_FILES=(catbot-rollback go-back.sh README.txt)
CATBOT_ALL_MANAGED_FILES=(
    catbot-v2
    catbot-cli
    catbot-rollback
    go-back.sh
    version.json
    desktop-common.sh
    install.sh
    README.txt
    .catbot-v2-installed
)

usage() {
    cat <<'EOF'
Usage: ./install.sh [--uninstall]

Installs Catbot V2 for the current user into ~/.local/lib/catbot-v2 (no sudo, no Rust toolchain).
Adds icons, an application menu entry, and a Desktop shortcut when a Desktop folder exists.

Options:
  --uninstall   Remove the installed app, icons, and shortcuts. Keeps all user data untouched.
  -h, --help    Show this message.
EOF
}

canon_path() {
    readlink -m -- "$1"
}

paths_overlap() {
    local a="$1"
    local b="$2"
    [[ "$a" == "$b" || "$a" == "$b"/* || "$b" == "$a"/* ]]
}

validate_paths() {
    catbot_reject_control_chars "HOME" "$HOME"
    catbot_reject_control_chars "XDG_DATA_HOME" "$DATA_HOME"
    catbot_reject_control_chars "XDG_CONFIG_HOME" "$CONFIG_HOME"
    catbot_reject_control_chars "Desktop path" "$DESKTOP_DIR"
    catbot_reject_control_chars "Script directory" "$SCRIPT_DIR"
    if [[ -n "$CUSTOM_DATA_DIR" ]]; then
        catbot_reject_control_chars "CATBOT_V2_HOME" "$CUSTOM_DATA_DIR"
    fi

    local canon_home canon_install canon_local canon_default_data canon_custom_data
    canon_home="$(canon_path "$HOME")"
    canon_local="$(canon_path "$HOME/.local")"
    canon_install="$(canon_path "$INSTALL_DIR")"
    canon_default_data="$(canon_path "$DEFAULT_DATA_DIR")"

    if [[ "$canon_install" == "/" || "$canon_install" == "$canon_home" || "$canon_install" == "$canon_local" ]]; then
        echo "ERROR: Refusing unsafe install path: $canon_install" >&2
        exit 1
    fi
    if [[ "$canon_install" != "$canon_home"/* ]]; then
        echo "ERROR: Install path ($canon_install) resolves outside HOME ($canon_home)." >&2
        exit 1
    fi
    if paths_overlap "$canon_install" "$canon_default_data"; then
        echo "ERROR: Install path ($canon_install) overlaps user data ($canon_default_data)." >&2
        exit 1
    fi
    if [[ -n "$CUSTOM_DATA_DIR" ]]; then
        canon_custom_data="$(canon_path "$CUSTOM_DATA_DIR")"
        if paths_overlap "$canon_install" "$canon_custom_data"; then
            echo "ERROR: Install path ($canon_install) overlaps CATBOT_V2_HOME ($canon_custom_data)." >&2
            exit 1
        fi
    fi
}

has_webkitgtk41() {
    local ldconfig_bin=""
    if command -v ldconfig >/dev/null 2>&1; then
        ldconfig_bin="$(command -v ldconfig)"
    elif [[ -x /sbin/ldconfig ]]; then
        ldconfig_bin="/sbin/ldconfig"
    elif [[ -x /usr/sbin/ldconfig ]]; then
        ldconfig_bin="/usr/sbin/ldconfig"
    fi

    if [[ -n "$ldconfig_bin" ]]; then
        if "$ldconfig_bin" -p 2>/dev/null | grep -q 'libwebkit2gtk-4\.1\.so'; then
            return 0
        fi
    fi

    local p
    for p in \
        /usr/lib/x86_64-linux-gnu/libwebkit2gtk-4.1.so* \
        /usr/lib64/libwebkit2gtk-4.1.so* \
        /usr/lib/libwebkit2gtk-4.1.so* \
        /lib/x86_64-linux-gnu/libwebkit2gtk-4.1.so* \
        /lib64/libwebkit2gtk-4.1.so* \
        /lib/libwebkit2gtk-4.1.so*; do
        if [[ -e "$p" ]]; then
            return 0
        fi
    done
    return 1
}

install_owned_symlink() {
    local target="$1"
    local link_path="$2"
    if [[ ! -e "$link_path" && ! -L "$link_path" ]]; then
        ln -sfnT -- "$target" "$link_path"
    elif [[ -L "$link_path" ]]; then
        local existing
        existing="$(readlink -- "$link_path" || true)"
        case "$existing" in
            "$INSTALL_DIR"/*)
                ln -sfnT -- "$target" "$link_path"
                ;;
            *)
                echo "NOTE: Leaving existing symlink at $link_path (points to $existing)."
                ;;
        esac
    else
        echo "NOTE: Leaving existing file at $link_path (not managed by Catbot V2)."
    fi
}

remove_owned_symlink() {
    local link_path="$1"
    local expected_target="$2"
    if [[ -L "$link_path" ]]; then
        local target
        target="$(readlink -- "$link_path" || true)"
        if [[ "$target" == "$expected_target" ]]; then
            rm -f -- "$link_path"
        fi
    fi
}

autostart_matches_installed_binary() {
    local autostart_file="$1"
    local bin_path="$2"
    [[ -f "$autostart_file" && ! -L "$autostart_file" ]] || return 1
    # Matches crates/catbot-server/src/desktop_prefs.rs::autostart::set_in escaping:
    # replace '%' with '%%' and '"' with '\"', then Exec="<exec>" --hidden
    local exec_escaped="$bin_path"
    exec_escaped="${exec_escaped//%/%%}"
    exec_escaped="${exec_escaped//\"/\\\"}"
    grep -Fxq -- "Exec=\"${exec_escaped}\" --hidden" "$autostart_file"
}

do_uninstall() {
    validate_paths

    if [[ ! -d "$INSTALL_DIR" || -L "$INSTALL_DIR" ]]; then
        echo "ERROR: Catbot V2 install folder not found at $INSTALL_DIR; refusing to remove anything." >&2
        exit 1
    fi
    if [[ ! -f "$INSTALL_MARKER" || -L "$INSTALL_MARKER" ]]; then
        echo "ERROR: Catbot V2 install marker not found ($INSTALL_MARKER); refusing to remove anything." >&2
        exit 1
    fi

    echo "==> Removing Catbot V2 application files from $INSTALL_DIR..."
    local f target_path
    for f in "${CATBOT_ALL_MANAGED_FILES[@]}"; do
        target_path="$INSTALL_DIR/$f"
        if [[ -d "$target_path" && ! -L "$target_path" ]]; then
            echo "NOTE: Skipping unexpected directory $target_path."
            continue
        fi
        rm -f -- "$target_path"
    done

    if ! rmdir -- "$INSTALL_DIR" 2>/dev/null; then
        echo "NOTE: Left $INSTALL_DIR because extra files remain:"
        ls -A -- "$INSTALL_DIR" 2>/dev/null || true
    fi

    remove_owned_symlink "$BIN_DIR/catbot-v2" "$INSTALL_DIR/catbot-v2"
    remove_owned_symlink "$BIN_DIR/catbot-cli" "$INSTALL_DIR/catbot-cli"

    echo "==> Checking desktop shortcuts and icons..."
    local expected_by="$INSTALL_DIR/install.sh"
    local menu_entry="$APP_DIR/catbot-v2.desktop"
    if catbot_desktop_owned_by "$menu_entry" "$expected_by"; then
        rm -f -- "$menu_entry"
        catbot_uninstall_icons "$ICON_BASE"
    elif [[ -e "$menu_entry" || -L "$menu_entry" ]]; then
        echo "NOTE: Leaving $menu_entry and icons (not installed by $expected_by)."
    fi

    if [[ -n "$DESKTOP_DIR" ]]; then
        local desktop_entry="$DESKTOP_DIR/Catbot V2.desktop"
        if catbot_desktop_owned_by "$desktop_entry" "$expected_by"; then
            rm -f -- "$desktop_entry"
        elif [[ -e "$desktop_entry" || -L "$desktop_entry" ]]; then
            echo "NOTE: Leaving $desktop_entry (not installed by $expected_by)."
        fi
    fi

    local autostart_file="$CONFIG_HOME/autostart/catbot-v2.desktop"
    if autostart_matches_installed_binary "$autostart_file" "$INSTALL_DIR/catbot-v2"; then
        rm -f -- "$autostart_file"
    fi

    # Do not delete the shared KDE icon-cache file on uninstall.
    catbot_refresh_desktop_caches "$ICON_BASE" "$APP_DIR" 0

    echo "==> Uninstalled Catbot V2."
    echo "    User data left untouched in: $DEFAULT_DATA_DIR"
}

preflight_bundle() {
    local icon_src="$SCRIPT_DIR/icons"
    local req sz
    for req in "${CATBOT_REQUIRED_BUNDLE_FILES[@]}"; do
        if [[ ! -f "$SCRIPT_DIR/$req" ]]; then
            echo "ERROR: Missing bundled file: $SCRIPT_DIR/$req" >&2
            exit 1
        fi
    done
    if [[ ! -d "$icon_src" ]]; then
        echo "ERROR: Missing bundled icons folder: $icon_src" >&2
        exit 1
    fi
    for sz in "${CATBOT_ICON_SIZES[@]}"; do
        if [[ ! -f "$icon_src/catbot-v2-${sz}.png" ]]; then
            echo "ERROR: Missing bundled icon: $icon_src/catbot-v2-${sz}.png" >&2
            exit 1
        fi
    done
    if [[ ! -f "$icon_src/catbot-v2.svg" ]]; then
        echo "ERROR: Missing bundled icon: $icon_src/catbot-v2.svg" >&2
        exit 1
    fi
    if [[ -e "$INSTALL_DIR" && ( ! -d "$INSTALL_DIR" || -L "$INSTALL_DIR" ) ]]; then
        echo "ERROR: Install path exists and is not a real directory: $INSTALL_DIR" >&2
        exit 1
    fi
}

do_install() {
    validate_paths
    preflight_bundle

    local icon_src="$SCRIPT_DIR/icons"

    echo "==> Installing Catbot V2 into $INSTALL_DIR..."
    mkdir -p -- "$INSTALL_DIR"

    # Replace binaries atomically (temp file in same directory + mv -fT) so upgrading
    # while Catbot V2 is running never leaves a half-copied binary.
    catbot_atomic_install_file "$SCRIPT_DIR/catbot-v2" "$INSTALL_DIR/catbot-v2" 755
    catbot_atomic_install_file "$SCRIPT_DIR/catbot-cli" "$INSTALL_DIR/catbot-cli" 755

    local opt mode
    for opt in "${CATBOT_OPTIONAL_BUNDLE_FILES[@]}"; do
        if [[ -f "$SCRIPT_DIR/$opt" ]]; then
            case "$opt" in
                catbot-rollback|go-back.sh) mode=755 ;;
                *) mode=644 ;;
            esac
            catbot_atomic_install_file "$SCRIPT_DIR/$opt" "$INSTALL_DIR/$opt" "$mode"
        elif [[ -f "$INSTALL_DIR/$opt" || -L "$INSTALL_DIR/$opt" ]]; then
            # Clean up known optional files from an older version no longer shipped.
            rm -f -- "$INSTALL_DIR/$opt"
        fi
    done

    catbot_atomic_install_file "$SCRIPT_DIR/version.json" "$INSTALL_DIR/version.json" 644
    catbot_atomic_install_file "$SCRIPT_DIR/desktop-common.sh" "$INSTALL_DIR/desktop-common.sh" 644
    catbot_atomic_install_file "$SCRIPT_DIR/install.sh" "$INSTALL_DIR/install.sh" 755
    catbot_atomic_write_text "installed_by=catbot-v2-linux-installer"$'\n' "$INSTALL_MARKER" 644

    # Convenience symlinks in ~/.local/bin (only created/updated when absent or owned by us).
    mkdir -p -- "$BIN_DIR"
    install_owned_symlink "$INSTALL_DIR/catbot-v2" "$BIN_DIR/catbot-v2"
    install_owned_symlink "$INSTALL_DIR/catbot-cli" "$BIN_DIR/catbot-cli"

    echo "==> Installing icons into $ICON_BASE..."
    catbot_install_icons "$icon_src" "$ICON_BASE"

    echo "==> Installing application menu entry ($APP_DIR/catbot-v2.desktop)..."
    catbot_install_desktop_entries \
        "$INSTALL_DIR/catbot-v2" \
        "$INSTALL_DIR" \
        "$ICON_BASE" \
        "$APP_DIR" \
        "$DESKTOP_DIR" \
        "$INSTALL_DIR/install.sh"

    echo "==> Refreshing desktop and icon caches..."
    catbot_refresh_desktop_caches "$ICON_BASE" "$APP_DIR" 1

    if ! has_webkitgtk41; then
        echo ""
        echo "NOTE: WebKitGTK 4.1 was not found. On Ubuntu, Kubuntu, Mint and Debian, run:"
        echo "sudo apt install libwebkit2gtk-4.1-0"
    fi

    echo ""
    echo "==> Installed Catbot V2 cleanly!"
    echo "    App:       $INSTALL_DIR/catbot-v2"
    echo "    CLI:       $INSTALL_DIR/catbot-cli"
    echo "    Menu:      $APP_DIR/catbot-v2.desktop"
    if [[ -n "$DESKTOP_DIR" && -d "$DESKTOP_DIR" ]]; then
        echo "    Desktop:   $DESKTOP_DIR/Catbot V2.desktop"
    fi
    echo "    Uninstall: \"$INSTALL_DIR/install.sh\" --uninstall"
    echo "    You can safely delete this download folder now."
}

case "${1:-}" in
    "")
        do_install
        ;;
    --uninstall)
        do_uninstall
        ;;
    -h|--help)
        usage
        ;;
    *)
        echo "ERROR: Unknown option: $1" >&2
        usage >&2
        exit 1
        ;;
esac
