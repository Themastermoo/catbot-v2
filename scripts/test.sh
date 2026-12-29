#!/usr/bin/env bash
# Run cargo test with a per-run isolated TMPDIR (cleaned on exit/interrupt) and automatic
# stale target/debug build-hash and incremental pruning after the run completes.
set -euo pipefail

SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd -- "$SCRIPT_DIR/.." && pwd)"

BASE_TMP="${TMPDIR:-/tmp}"
RUN_TMP="$(mktemp -d "${BASE_TMP%/}/catbot-test.XXXXXX")"
cleanup() {
    rm -rf "$RUN_TMP"
}
trap cleanup EXIT INT TERM

cd "$REPO_ROOT"
set +e
TMPDIR="$RUN_TMP" cargo test "$@"
status=$?
set -e

"$SCRIPT_DIR/prune-target.sh" --quiet || true
exit "$status"
