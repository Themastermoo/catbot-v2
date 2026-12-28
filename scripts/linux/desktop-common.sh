#!/usr/bin/env bash
# Shared Linux desktop-integration helpers for Catbot V2 installers.
# Sourced by scripts/linux/install.sh (release tarball) and scripts/install-app.sh (source checkout).
# Uses plain bash + coreutils only; optional desktop tools are skipped quietly if missing.

CATBOT_ICON_SIZES=(16 32 48 64 128 256 512)
_CATBOT_TMP_FILES=()

# Clean up any in-flight temp files created by helpers on exit/interrupt.
catbot_cleanup_tmp_files() {
    local f
    for f in "${_CATBOT_TMP_FILES[@]:-}"; do
        if [[ -n "$f" && -e "$f" ]]; then
            rm -f -- "$f" 2>/dev/null || true
        fi
    done
    _CATBOT_TMP_FILES=()
}

# Reject any path containing newlines or other ASCII control characters.
catbot_reject_control_chars() {
    local label="$1"
    local val="$2"
    if [[ "$val" == *[[:cntrl:]]* ]]; then
        echo "ERROR: $label contains control characters or newlines." >&2
        return 1
    fi
}

# Escape a file path for use inside double quotes in a Desktop Entry Exec= value.
# Per freedesktop Desktop Entry Spec: inside "...", escape \, ", `, $, and double %.
catbot_desktop_escape_exec() {
    local s="$1"
    s="${s//\\/\\\\}"
    s="${s//\"/\\\"}"
    s="${s//\`/\\\`}"
    s="${s//\$/\\\$}"
    s="${s//%/%%}"
    printf '%s' "$s"
}

# Escape a value for a Desktop Entry string key (e.g. Path=, Icon=).
catbot_desktop_escape_string() {
    local s="$1"
    s="${s//\\/\\\\}"
    printf '%s' "$s"
}

# Resolve the user's Desktop directory, or print $HOME/Desktop fallback.
catbot_desktop_dir() {
    local candidate=""
    if [[ -n "${XDG_DESKTOP_DIR:-}" ]]; then
        candidate="$XDG_DESKTOP_DIR"
    elif command -v xdg-user-dir >/dev/null 2>&1; then
        candidate="$(xdg-user-dir DESKTOP 2>/dev/null || true)"
        # xdg-user-dir returns $HOME itself when Desktop is unconfigured.
        if [[ -z "$candidate" || "$candidate" == "$HOME" || "$candidate" == "$HOME/" ]]; then
            candidate="$HOME/Desktop"
        fi
    else
        candidate="$HOME/Desktop"
    fi
    printf '%s' "$candidate"
}

# Atomically install a single file into a destination path without following symlinks
# or dropping files into an existing directory. Safe while a binary is running.
# Usage: catbot_atomic_install_file <src> <dst> <mode>
catbot_atomic_install_file() {
    local src="$1"
    local dst="$2"
    local mode="$3"
    local dst_dir tmp

    if [[ ! -f "$src" ]]; then
        echo "ERROR: Missing source file: $src" >&2
        return 1
    fi
    if [[ -d "$dst" && ! -L "$dst" ]]; then
        echo "ERROR: Destination is a directory, not a file: $dst" >&2
        return 1
    fi

    dst_dir="$(dirname -- "$dst")"
    mkdir -p -- "$dst_dir"
    tmp="$(mktemp "$dst_dir/.catbot-install.XXXXXX")"
    _CATBOT_TMP_FILES+=("$tmp")
    if ! cp -- "$src" "$tmp" || ! chmod "$mode" -- "$tmp" || ! mv -fT -- "$tmp" "$dst"; then
        rm -f -- "$tmp"
        echo "ERROR: Failed to install $dst" >&2
        return 1
    fi
}

# Atomically write text content to a destination path without following symlinks
# or overwriting a directory.
# Usage: catbot_atomic_write_text <content> <dst> <mode>
catbot_atomic_write_text() {
    local content="$1"
    local dst="$2"
    local mode="$3"
    local dst_dir tmp

    if [[ -d "$dst" && ! -L "$dst" ]]; then
        echo "ERROR: Destination is a directory, not a file: $dst" >&2
        return 1
    fi

    dst_dir="$(dirname -- "$dst")"
    mkdir -p -- "$dst_dir"
    tmp="$(mktemp "$dst_dir/.catbot-write.XXXXXX")"
    _CATBOT_TMP_FILES+=("$tmp")
    if ! printf '%s' "$content" > "$tmp" || ! chmod "$mode" -- "$tmp" || ! mv -fT -- "$tmp" "$dst"; then
        rm -f -- "$tmp"
        echo "ERROR: Failed to write $dst" >&2
        return 1
    fi
}

# Install all hicolor PNG icons (16..512) and scalable SVG atomically.
# Usage: catbot_install_icons <icon_src_dir> <icon_base_dir>
catbot_install_icons() {
    local icon_src="$1"
    local icon_base="$2"
    local sz src

    for sz in "${CATBOT_ICON_SIZES[@]}"; do
        src="$icon_src/catbot-v2-${sz}.png"
        if [[ ! -f "$src" ]]; then
            echo "ERROR: Missing icon file: $src" >&2
            return 1
        fi
        catbot_atomic_install_file "$src" "$icon_base/${sz}x${sz}/apps/catbot-v2.png" 644
    done

    src="$icon_src/catbot-v2.svg"
    if [[ ! -f "$src" ]]; then
        echo "ERROR: Missing icon file: $src" >&2
        return 1
    fi
    catbot_atomic_install_file "$src" "$icon_base/scalable/apps/catbot-v2.svg" 644
}

# Remove installed hicolor PNG icons and scalable SVG.
# Usage: catbot_uninstall_icons <icon_base_dir>
catbot_uninstall_icons() {
    local icon_base="$1"
    local sz

    for sz in "${CATBOT_ICON_SIZES[@]}"; do
        rm -f -- "$icon_base/${sz}x${sz}/apps/catbot-v2.png"
    done
    rm -f -- "$icon_base/scalable/apps/catbot-v2.svg"
}

# Return 0 if desktop_file is a regular file (not a symlink) whose X-CatbotV2-Installed-By
# line matches the expected installer path verbatim.
catbot_desktop_owned_by() {
    local desktop_file="$1"
    local expected_by="$2"
    local escaped
    [[ -f "$desktop_file" && ! -L "$desktop_file" ]] || return 1
    escaped="$(catbot_desktop_escape_string "$expected_by")"
    grep -Fxq -- "X-CatbotV2-Installed-By=${escaped}" "$desktop_file"
}

# Write the freedesktop application menu entry and (when a Desktop dir exists) Desktop shortcut
# safely via temp-file + atomic rename (never following symlinks).
# Usage: catbot_install_desktop_entries <bin_path> <work_dir> <icon_base> <app_dir> <desktop_dir> <installed_by>
catbot_install_desktop_entries() {
    local bin_path="$1"
    local work_dir="$2"
    local icon_base="$3"
    local app_dir="$4"
    local desktop_dir="$5"
    local installed_by="$6"

    local icon_abs="$icon_base/256x256/apps/catbot-v2.png"
    local exec_escaped path_escaped icon_escaped by_escaped
    exec_escaped="$(catbot_desktop_escape_exec "$bin_path")"
    path_escaped="$(catbot_desktop_escape_string "$work_dir")"
    icon_escaped="$(catbot_desktop_escape_string "$icon_abs")"
    by_escaped="$(catbot_desktop_escape_string "$installed_by")"

    local desktop_content
    desktop_content="[Desktop Entry]
Type=Application
Name=Catbot V2
GenericName=Local-First AI Workspace
Comment=Catbot V2 modular local-first bots, projects, voice, and Local Skydive
Exec=\"${exec_escaped}\"
Path=${path_escaped}
Icon=${icon_escaped}
Terminal=false
Categories=Network;Chat;Utility;
Keywords=catbot;catbotv2;ai;bots;ollama;local;studio;skydive;
StartupNotify=true
StartupWMClass=catbot-v2
X-CatbotV2-Installed-By=${by_escaped}
"

    catbot_atomic_write_text "$desktop_content" "$app_dir/catbot-v2.desktop" 644

    if [[ -n "$desktop_dir" && -d "$desktop_dir" ]]; then
        catbot_atomic_write_text "$desktop_content" "$desktop_dir/Catbot V2.desktop" 755
        if command -v gio >/dev/null 2>&1; then
            gio set "$desktop_dir/Catbot V2.desktop" metadata::trusted true 2>/dev/null || true
        fi
    fi
}

# Refresh desktop and icon caches when the relevant desktop tools exist.
# Usage: catbot_refresh_desktop_caches <icon_base> <app_dir> [clear_kde_kcache: 1|0]
catbot_refresh_desktop_caches() {
    local icon_base="$1"
    local app_dir="$2"
    local clear_kde_kcache="${3:-1}"

    if command -v update-desktop-database >/dev/null 2>&1; then
        update-desktop-database "$app_dir" 2>/dev/null || true
    fi
    if command -v gtk-update-icon-cache >/dev/null 2>&1; then
        gtk-update-icon-cache -f -t "$icon_base" 2>/dev/null || true
    fi
    if [[ "$clear_kde_kcache" == "1" ]]; then
        rm -f -- "${XDG_CACHE_HOME:-$HOME/.cache}/icon-cache.kcache" 2>/dev/null || true
    fi
    if command -v kbuildsycoca6 >/dev/null 2>&1; then
        kbuildsycoca6 --noincremental 2>/dev/null || true
    elif command -v kbuildsycoca5 >/dev/null 2>&1; then
        kbuildsycoca5 --noincremental 2>/dev/null || true
    fi
}
