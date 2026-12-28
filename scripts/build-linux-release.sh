#!/usr/bin/env bash
# Builds Linux x86-64 release binaries for Catbot V2 inside an Ubuntu 24.04 container
# so shipped ELF binaries target glibc 2.39 (Ubuntu 24.04 LTS / Debian 13+ compatible).
#
# Usage:
#   ./scripts/build-linux-release.sh [output_bin_dir]
set -euo pipefail

REPO="$(cd "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)"
IMAGE="${CATBOT_LINUX_BUILDER_IMAGE:-catbot-v2-linux-builder:ubuntu24.04}"
DOCKERFILE="$REPO/scripts/linux/Dockerfile.release"
TARGET_DIR="$REPO/target/linux-release-ubuntu2404"
OUT_BIN_DIR="${1:-$TARGET_DIR/release}"

RUNTIME=""
if command -v docker >/dev/null 2>&1 && docker info >/dev/null 2>&1; then
    RUNTIME="docker"
elif command -v podman >/dev/null 2>&1 && podman info >/dev/null 2>&1; then
    RUNTIME="podman"
else
    echo "ERROR: Neither docker nor podman is available and running. Cannot build Ubuntu 24.04 Linux release binaries." >&2
    exit 1
fi

echo "==> Ensuring Ubuntu 24.04 builder image ($IMAGE) via $RUNTIME..."
"$RUNTIME" build -q -t "$IMAGE" -f "$DOCKERFILE" "$REPO/scripts/linux" >/dev/null

mkdir -p "$TARGET_DIR"

HOST_CARGO_HOME="${CARGO_HOME:-$HOME/.cargo}"
MOUNT_ARGS=(
    -v "$REPO:/catbot-v2:ro"
    -v "$TARGET_DIR:/target"
)
OFFLINE_FLAG=""
if [[ -d "$HOST_CARGO_HOME/registry" ]]; then
    MOUNT_ARGS+=(-v "$HOST_CARGO_HOME/registry:/tmp/cargo/registry:ro")
    OFFLINE_FLAG="--offline"
fi

USER_ARGS=()
if [[ "$RUNTIME" == "podman" ]]; then
    USER_ARGS=(--userns=keep-id)
else
    USER_ARGS=(--user "$(id -u):$(id -g)")
fi

SEP=$'\x1f'
ENCODED_RUSTFLAGS="--remap-path-prefix=/tmp/builder-home=/home/builder${SEP}--remap-path-prefix=/tmp/cargo=/cargo${SEP}--remap-path-prefix=/usr/local/rustup=/rustup${SEP}--remap-path-prefix=/catbot-v2=/catbot-v2"
C_REMAP="-ffile-prefix-map=/tmp/builder-home=/home/builder -ffile-prefix-map=/tmp/cargo=/cargo -ffile-prefix-map=/catbot-v2=/catbot-v2"

echo "==> Building Linux release binaries inside Ubuntu 24.04 container..."
"$RUNTIME" run --rm \
    "${USER_ARGS[@]}" \
    "${MOUNT_ARGS[@]}" \
    -w /catbot-v2 \
    -e HOME=/tmp/builder-home \
    -e CARGO_HOME=/tmp/cargo \
    -e CARGO_TARGET_DIR=/target \
    -e CARGO_ENCODED_RUSTFLAGS="$ENCODED_RUSTFLAGS" \
    -e CFLAGS="$C_REMAP" \
    -e CXXFLAGS="$C_REMAP" \
    -e CARGO_NET_OFFLINE="${OFFLINE_FLAG:+true}" \
    "$IMAGE" \
    bash -euo pipefail -c "
        mkdir -p /tmp/builder-home /tmp/cargo
        cargo build --release ${OFFLINE_FLAG} -p catbot-app -p catbot-cli -p update-manager
    "

if [[ "$OUT_BIN_DIR" != "$TARGET_DIR/release" ]]; then
    mkdir -p "$OUT_BIN_DIR"
    cp "$TARGET_DIR/release/catbot-v2" "$OUT_BIN_DIR/catbot-v2"
    cp "$TARGET_DIR/release/catbot" "$OUT_BIN_DIR/catbot"
    cp "$TARGET_DIR/release/catbot-rollback" "$OUT_BIN_DIR/catbot-rollback"
fi

echo "==> Ubuntu 24.04 Linux release binaries ready in $OUT_BIN_DIR"
