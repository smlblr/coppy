#!/usr/bin/env bash
# Headless render verification for SCR-01 Popup (TASK-2.3.2; Criterion 4).
# Runs inside the isolated headless GNOME Shell with Wayland display and captures frames (a) through (l).
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"

cd "$REPO_ROOT"
TARGET_DIR="$("$SCRIPT_DIR/target-dir.sh")"
export CARGO_TARGET_DIR="$TARGET_DIR"

TEST_BIN="$(cargo test -p linuxxy --bin linuxxy --no-run --message-format=json 2>/dev/null | jq -r 'select(.profile.test == true) | .executable' | grep -v '^null$' | tail -n 1)"
if [[ -z "$TEST_BIN" || ! -x "$TEST_BIN" ]]; then
    echo "Failed to compile/locate test binary" >&2
    exit 1
fi

"$SCRIPT_DIR/headless-shell.sh" -- "$TEST_BIN" --ignored popup_ui --test-threads=1
