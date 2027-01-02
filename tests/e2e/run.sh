#!/usr/bin/env bash
# E2E runner: E1, E5, E9 (Phase-1.3) and E2, E3, E4, E7, E8 and the round trip (Phase-2.4), each in
# its own headless GNOME Shell. With COPPY_DESKTOP=kde each runs in headless KWin (TASK-5.3.4) and leaves its
# result file under <date>_Phase-5.3/<target>/.
set -euo pipefail
source "$(dirname "$(realpath "${BASH_SOURCE[0]}")")/../../scripts/target-exec.sh"; coppy_reexec_in_target "$(realpath "$0")" "$@"

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"
source "$REPO_ROOT/scripts/local-env.sh"
DATE_STR="$(date +%Y-%m-%d)"

echo "=== Building prerequisite binaries for E2E tests ==="
COPPY_TARGET_DIR="$("$REPO_ROOT/scripts/target-dir.sh")"
export COPPY_TARGET_DIR
(
    cd "$REPO_ROOT"
    cargo build ${COPPY_APP_FEATURES:-} -p coppy --bin coppy
    cargo build -p coppy-core --example read_history
    cargo build --manifest-path "$REPO_ROOT/tests/support/x11-source/Cargo.toml" \
        --target-dir "$COPPY_TARGET_DIR"
    if [[ "${COPPY_DESKTOP:-gnome}" == kde ]]; then
        for crate in kde-source kde-input kde-window kde-test-source; do
            cargo build --manifest-path "$REPO_ROOT/tests/support/$crate/Cargo.toml" --target-dir "$COPPY_TARGET_DIR"
        done
    fi
)
COPPY_TEST_BIN="$(cd "$REPO_ROOT" && cargo test ${COPPY_APP_FEATURES:-} -p coppy --bin coppy --no-run --message-format=json 2>/dev/null \
    | jq -r 'select(.profile.test == true) | .executable' | grep -v '^null$' | tail -n 1)"
[[ -x "$COPPY_TEST_BIN" ]] || { echo "run.sh: the coppy test binary was not built" >&2; exit 1; }
(cd "$REPO_ROOT" && cargo build -p coppy-core --example coppy-fixture)
GSETTINGS_SCHEMA_DIR="$(dirname "$(find -L "$COPPY_TARGET_DIR" -path '*coppy-*/out/schemas/gschemas.compiled' | head -1)")"
export COPPY_TEST_BIN GSETTINGS_SCHEMA_DIR
# The harness passes an allow-list only; these reach the flow through its command line.

FLOWS=("$@")
if [[ ${#FLOWS[@]} -eq 0 ]]; then
    FLOWS=(e1 e5 e9)
fi
if [[ "${COPPY_DESKTOP:-gnome}" == kde && " ${FLOWS[*]} " == *" e10 "* ]]; then
    # §15 item 23 is what a build without the KDE backend shows.
    COPPY_TEST_BIN_NO_KDE="$(cd "$REPO_ROOT" && cargo test --no-default-features -p coppy --bin coppy --no-run \
        --target-dir "$COPPY_TARGET_DIR/no-kde" --message-format=json 2>/dev/null \
        | jq -r 'select(.profile.test == true) | .executable' | grep -v '^null$' | tail -n 1)"
    [[ -x "$COPPY_TEST_BIN_NO_KDE" ]] || { echo "run.sh: the test binary without the kde feature was not built" >&2; exit 1; }
    export COPPY_TEST_BIN_NO_KDE
fi

OVERALL_STATUS=0

for flow in "${FLOWS[@]}"; do
    flow_script="$SCRIPT_DIR/$flow.sh"
    if [[ ! -f "$flow_script" ]]; then
        echo "Unknown flow: $flow (no script at $flow_script)" >&2
        exit 1
    fi

    case "$flow" in
        e1 | e5 | e9) E2E_ARCHIVE_DIR="${COPPY_EVIDENCE_ROOT}/${DATE_STR}_Phase-1.3" ;;
        e3 | e10 | cli) E2E_ARCHIVE_DIR="${COPPY_EVIDENCE_ROOT}/${DATE_STR}_TASK-3.4.4" ;;
        *) E2E_ARCHIVE_DIR="${COPPY_EVIDENCE_ROOT}/${DATE_STR}_Phase-2.4" ;;
    esac
    if [[ "${COPPY_DESKTOP:-gnome}" == kde ]]; then
        E2E_ARCHIVE_DIR="${COPPY_EVIDENCE_ROOT}/${DATE_STR}_Phase-5.3/${COPPY_TARGET}"
    fi
    export E2E_ARCHIVE_DIR
    mkdir -p "$E2E_ARCHIVE_DIR"
    SHELL_LOG="$E2E_ARCHIVE_DIR/shell_${flow}.log"
    echo "------------------------------------------------------------------"
    echo "Running flow $flow through the headless harness (${COPPY_DESKTOP:-gnome})..."
    echo "------------------------------------------------------------------"

    set +e
    if [[ "$flow" == e10 ]]; then
        # A driver of several headless sessions (the conditions differ in how the session or the app starts).
        bash "$flow_script"
        FLOW_CODE=$?
    elif [[ "${COPPY_DESKTOP:-gnome}" == kde ]]; then
        SHELL_LOG="$E2E_ARCHIVE_DIR/kwin_${flow}.log"
        "$REPO_ROOT/scripts/headless-kwin.sh" --target "$COPPY_TARGET" --log "$SHELL_LOG" \
            -- env E2E_ARCHIVE_DIR="$E2E_ARCHIVE_DIR" COPPY_TARGET_DIR="$COPPY_TARGET_DIR" COPPY_TEST_BIN="$COPPY_TEST_BIN" \
            COPPY_DESKTOP=kde COPPY_DEBUG_TIMING=1 GSETTINGS_SCHEMA_DIR="$GSETTINGS_SCHEMA_DIR" bash "$flow_script"
        FLOW_CODE=$?
    else
        COPPY_DEBUG_TIMING=1 "$REPO_ROOT/scripts/headless-shell.sh" \
            --extension coppy-test-source@smlblr.github.io \
            --x11 \
            --log "$SHELL_LOG" \
            -- env E2E_ARCHIVE_DIR="$E2E_ARCHIVE_DIR" COPPY_TEST_BIN="$COPPY_TEST_BIN" \
            GSETTINGS_SCHEMA_DIR="$GSETTINGS_SCHEMA_DIR" bash "$flow_script"
        FLOW_CODE=$?
    fi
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
echo "Evidence reports generated in: ${E2E_ARCHIVE_DIR:-}"
echo "=================================================================="
exit 0
