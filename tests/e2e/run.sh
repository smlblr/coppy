#!/usr/bin/env bash
# E2E test runner for Phase 1.3: executes E1, E5, E9 inside headless GNOME Shell.
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"
WORKSPACE_ROOT="$(cd "$REPO_ROOT/../.." && pwd)"
DATE_STR="$(date +%Y-%m-%d)"
ARCHIVE_DIR="${WORKSPACE_ROOT}/verification-archive/${DATE_STR}_Phase-1.3"
mkdir -p "$ARCHIVE_DIR"

echo "=== Building prerequisite binaries for E2E tests ==="
LINUXXY_TARGET_DIR="$("$REPO_ROOT/scripts/target-dir.sh")"
export LINUXXY_TARGET_DIR
(
    cd "$REPO_ROOT"
    cargo build -p linuxxy --bin linuxxy
    cargo build -p linuxxy-core --example read_history
    cargo build --manifest-path "$REPO_ROOT/tests/support/x11-source/Cargo.toml" \
        --target-dir "$LINUXXY_TARGET_DIR"
)

FLOWS=("$@")
if [[ ${#FLOWS[@]} -eq 0 ]]; then
    FLOWS=(e1 e5 e9)
fi

OVERALL_STATUS=0

for flow in "${FLOWS[@]}"; do
    flow_script="$SCRIPT_DIR/$flow.sh"
    if [[ ! -f "$flow_script" ]]; then
        echo "Unknown flow: $flow (no script at $flow_script)" >&2
        exit 1
    fi

    SHELL_LOG="$ARCHIVE_DIR/shell_${flow}.log"
    echo "------------------------------------------------------------------"
    echo "Running flow $flow through headless-shell.sh..."
    echo "------------------------------------------------------------------"

    set +e
    LINUXXY_DEBUG_TIMING=1 "$REPO_ROOT/scripts/headless-shell.sh" \
        --extension linuxxy-test-source@smlblr.github.io \
        --x11 \
        --log "$SHELL_LOG" \
        -- bash "$flow_script"
    FLOW_CODE=$?
    set -e

    if [[ "$FLOW_CODE" -eq 125 ]]; then
        echo "CRITICAL: headless-shell harness failed on flow $flow (exit 125)" >&2
        exit 125
    elif [[ "$FLOW_CODE" -ne 0 ]]; then
        echo "FAILED: Flow $flow exited with code $FLOW_CODE" >&2
        OVERALL_STATUS="$FLOW_CODE"
    else
        echo "SUCCESS: Flow $flow passed cleanly."
    fi
done

if [[ "$OVERALL_STATUS" -ne 0 ]]; then
    echo "E2E run finished with failures (exit $OVERALL_STATUS)" >&2
    exit "$OVERALL_STATUS"
fi

echo "=================================================================="
echo "All E2E flows (${FLOWS[*]}) passed successfully!"
echo "Evidence reports generated in: $ARCHIVE_DIR"
echo "=================================================================="
exit 0
