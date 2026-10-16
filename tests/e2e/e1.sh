#!/usr/bin/env bash
# E2E Flow E1: 1,000 scripted copies in order, none dropped, byte-identical.
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
source "$SCRIPT_DIR/lib.sh"

echo "=== Running E2E Flow E1 (1,000 scripted copies) ==="
TMP_DIR="$(mktemp -d -t linuxxy-e1.XXXXXX)"
trap 'rm -rf "$TMP_DIR"' EXIT

DATA_DIR="$TMP_DIR/e1_data"
LOG_FILE="$TMP_DIR/e1_app.log"
STORE_DIR="$DATA_DIR/linuxxy"

# Override default 200 history size so all 1,000 copies are retained (TASK-1.3.3)
export LINUXXY_HISTORY_SIZE=1500

APP_PID="$(start_app "$DATA_DIR" "$LOG_FILE")"
echo "  App started with PID $APP_PID"

X11_COPIES=0
WAYLAND_COPIES=0
TOTAL_COPIES=1000

echo "  Pacing $TOTAL_COPIES copies through test-source and X11 source..."
for i in $(seq 0 $((TOTAL_COPIES - 1))); do
    EXPECTED_COUNT=$((i + 1))

    TXT_FILE="$TMP_DIR/item_$i.txt"
    "$READ_HIST_BIN" print_e1_text "$i" > "$TXT_FILE"

    if (( i % 50 == 0 )); then
        # Sourced from X11 (XWayland selection owner)
        "$X11_SOURCE_BIN" \
            --target "UTF8_STRING=$TXT_FILE" \
            --target "text/plain;charset=utf-8=$TXT_FILE" \
            --hold-ms 1500 >/dev/null 2>&1 &
        X11_PID=$!
        X11_COPIES=$((X11_COPIES + 1))
    else
        # Sourced from GNOME test-source extension (via SetFile so exact bytes including trailing newlines are preserved)
        set_clipboard_file "text/plain;charset=utf-8" "$TXT_FILE"
        WAYLAND_COPIES=$((WAYLAND_COPIES + 1))
    fi

    # Pace each copy by waiting for the row in SQLite (deadline 5 s)
    if ! "$READ_HIST_BIN" wait_for_count "$STORE_DIR" "$EXPECTED_COUNT" 5 >/dev/null; then
        echo "E1 FAILED at copy index $i (expected count $EXPECTED_COUNT)" >&2
        cat "$LOG_FILE" >&2
        stop_app "$APP_PID"
        exit 1
    fi
    rm -f "$TXT_FILE"

    if (( (i + 1) % 100 == 0 )); then
        echo "    ... $EXPECTED_COUNT / $TOTAL_COPIES copies recorded"
    fi
done

# Verify app is still running with unchanged PID
if ! kill -0 "$APP_PID" 2>/dev/null; then
    echo "E1 FAILED: App died during run or PID changed!" >&2
    exit 1
fi

# Verify rows, ordering and byte-identity
echo "  Verifying all $TOTAL_COPIES rows in database..."
if ! "$READ_HIST_BIN" verify_e1 "$STORE_DIR" "$TOTAL_COPIES"; then
    echo "E1 FAILED: Database row verification failed!" >&2
    stop_app "$APP_PID"
    exit 1
fi

stop_app "$APP_PID"

# Write evidence artifact
RESULT_FILE="$ARCHIVE_DIR/e1-result.md"
cat <<EOF > "$RESULT_FILE"
# E2E Flow E1 Verification Report

- **Date:** $(date -Iseconds)
- **Flow:** E1 (1,000 scripted copies, ordered, none dropped)
- **Status:** PASSED

## Summary
- **Total Copies:** $TOTAL_COPIES
- **X11 / XWayland Copies:** $X11_COPIES
- **Wayland / TestSource Copies:** $WAYLAND_COPIES
- **App PID Preserved:** $APP_PID (ran continuously without restart)
- **Row Count:** 1,000 items in SQLite store
- **Ordering:** \`first_copied_at\` strictly monotonic and increasing
- **Payload Verification:** All 1,000 texts byte-identical to generated fixtures (including CJK, emoji with ZWJ, CRLF, symbols, 64 KiB line)

## Artifacts
- \`e1-app.log\`, \`shell_e1.log\`
EOF
cp "$LOG_FILE" "$ARCHIVE_DIR/e1-app.log"

echo "=== E1 PASSED successfully! Report written to $RESULT_FILE ==="
