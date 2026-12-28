#!/usr/bin/env bash
# Installs (or uninstalls) Catbot V2 for the current user from a downloaded Linux release bundle.
# Needs no Rust toolchain, no sudo, and no network access.
set -euo pipefail

if [[ -z "${HOME:-}" ]]; then
    echo "ERROR: HOME is not set." >&2
    exit 1
fi

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
HELPER="$SCRIPT_DIR/desktop-common.sh"
if [[ ! -f "$HELPER" ]]; then
    echo "ERROR: Missing helper script: $HELPER" >&2
    exit 1
fi
# shellcheck source=desktop-common.sh
source "$HELPER"

INSTALL_DIR="${CATBOT_V2_INSTALL_DIR:-$HOME/.local/lib/catbot-v2}"
BIN_DIR="$HOME/.local/bin"
DATA_DIR="${CATBOT_V2_HOME:-$HOME/.local/share/catbot-v2}"
DATA_HOME="${XDG_DATA_HOME:-$HOME/.local/share}"
CONFIG_HOME="${XDG_CONFIG_HOME:-$HOME/.config}"
ICON_BASE="$DATA_HOME/icons/hicolor"
APP_DIR="$DATA_HOME/applications"
DESKTOP_DIR="$(catbot_desktop_dir)"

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

remove_owned_symlink() {
    local link_path="$1"
    local expected_prefix="$2"
    if [[ -L "$link_path" ]]; then
        local target
        target="$(readlink "$link_path" || true)"
        case "$target" in
            "$expected_prefix"/*)
                rm -f "$link_path"
                ;;
        esac
    fi
}

do_uninstall() {
    if [[ -z "$INSTALL_DIR" || "$INSTALL_DIR" == "/" || "$INSTALL_DIR" == "$HOME" || "$INSTALL_DIR" == "$DATA_DIR" ]]; then
        echo "ERROR: Refusing unsafe install directory for uninstall: $INSTALL_DIR" >&2
        exit 1
    fi

    echo "==> Removing Catbot V2 application files from $INSTALL_DIR..."
    rm -rf "$INSTALL_DIR"

    remove_owned_symlink "$BIN_DIR/catbot-v2" "$INSTALL_DIR"
    remove_owned_symlink "$BIN_DIR/catbot-cli" "$INSTALL_DIR"

    echo "==> Removing icons and desktop shortcuts..."
    catbot_uninstall_icons_and_desktop "$ICON_BASE" "$APP_DIR" "$DESKTOP_DIR"

    local autostart_file="$CONFIG_HOME/autostart/catbot-v2.desktop"
    if [[ -f "$autostart_file" ]] && grep -Fq "$INSTALL_DIR/catbot-v2" "$autostart_file" 2>/dev/null; then
        rm -f "$autostart_file"
    fi

    catbot_refresh_desktop_caches "$ICON_BASE" "$APP_DIR"

    echo "==> Uninstalled Catbot V2."
    echo "    User data left untouched in: $DATA_DIR"
}

do_install() {
    if [[ "$INSTALL_DIR" == "$DATA_DIR" || "$INSTALL_DIR" == "$DATA_DIR"/* ]]; then
        echo "ERROR: Install directory ($INSTALL_DIR) must be separate from user data ($DATA_DIR)." >&2
        exit 1
    fi

    local icon_src="$SCRIPT_DIR/icons"
    local req
    for req in catbot-v2 catbot-cli version.json; do
        if [[ ! -f "$SCRIPT_DIR/$req" ]]; then
            echo "ERROR: Missing bundled file: $SCRIPT_DIR/$req" >&2
            exit 1
        fi
    done
    if [[ ! -d "$icon_src" ]]; then
        echo "ERROR: Missing bundled icons folder: $icon_src" >&2
        exit 1
    fi

    echo "==> Installing Catbot V2 into $INSTALL_DIR..."
    mkdir -p "$INSTALL_DIR"

    # Replace binaries atomically (temp file in same directory + rename) so upgrading
    # while Catbot V2 is running never leaves a half-copied binary.
    catbot_atomic_install_file "$SCRIPT_DIR/catbot-v2" "$INSTALL_DIR/catbot-v2" 755
    catbot_atomic_install_file "$SCRIPT_DIR/catbot-cli" "$INSTALL_DIR/catbot-cli" 755
    if [[ -f "$SCRIPT_DIR/catbot-rollback" ]]; then
        catbot_atomic_install_file "$SCRIPT_DIR/catbot-rollback" "$INSTALL_DIR/catbot-rollback" 755
    fi
    if [[ -f "$SCRIPT_DIR/go-back.sh" ]]; then
        catbot_atomic_install_file "$SCRIPT_DIR/go-back.sh" "$INSTALL_DIR/go-back.sh" 755
    fi
    catbot_atomic_install_file "$SCRIPT_DIR/version.json" "$INSTALL_DIR/version.json" 644
    catbot_atomic_install_file "$SCRIPT_DIR/desktop-common.sh" "$INSTALL_DIR/desktop-common.sh" 644
    catbot_atomic_install_file "$SCRIPT_DIR/install.sh" "$INSTALL_DIR/install.sh" 755
    if [[ -f "$SCRIPT_DIR/README.txt" ]]; then
        catbot_atomic_install_file "$SCRIPT_DIR/README.txt" "$INSTALL_DIR/README.txt" 644
    fi

    # Convenience symlinks in ~/.local/bin so catbot-cli and catbot-v2 work from a terminal.
    mkdir -p "$BIN_DIR"
    ln -sfn "$INSTALL_DIR/catbot-v2" "$BIN_DIR/catbot-v2"
    ln -sfn "$INSTALL_DIR/catbot-cli" "$BIN_DIR/catbot-cli"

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
    catbot_refresh_desktop_caches "$ICON_BASE" "$APP_DIR"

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
