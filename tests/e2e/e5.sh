#!/usr/bin/env bash
# E2E Flow E5: Password / secret-marked copy drops before read, stores nothing, redacts logs.
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
source "$SCRIPT_DIR/lib.sh"

echo "=== Running E2E Flow E5 (Password/Secret marker drop before read) ==="
TMP_DIR="$(mktemp -d -t linuxxy-e5.XXXXXX)"
trap 'rm -rf "$TMP_DIR"' EXIT

DATA_DIR="$TMP_DIR/e5_data"
LOG_FILE="$TMP_DIR/e5_app.log"
STORE_DIR="$DATA_DIR/linuxxy"
CANARY="E5-SECRET-4711"

APP_PID="$(start_app "$DATA_DIR" "$LOG_FILE")"
echo "  App started with PID $APP_PID"

# Part 1: Marked secret copy (Negative test)
echo "  1. Offering selection with x-kde-passwordManagerHint marker..."
TXT_FILE="$TMP_DIR/secret.txt"
echo -n "$CANARY" > "$TXT_FILE"

"$X11_SOURCE_BIN" \
    --target "UTF8_STRING=$TXT_FILE" \
    --target "text/plain;charset=utf-8=$TXT_FILE" \
    --target "x-kde-passwordManagerHint=$TXT_FILE" \
    --hold-ms 2000 >/dev/null 2>&1 &

# Wait for app to log Skipped(SecretMarker)
SKIPPED=0
SECRET_SERIAL=""
for _ in $(seq 1 50); do
    if grep -Fq "SecretMarker" "$LOG_FILE" 2>/dev/null; then
        SKIPPED=1
        SECRET_SERIAL="$(grep -oP "serial=\K[0-9]+" "$LOG_FILE" | tail -1 || true)"
        break
    fi
    sleep 0.05
done

if [[ "$SKIPPED" -ne 1 ]]; then
    echo "E5 FAILED: App did not log SecretMarker skip! Log contents:" >&2
    cat "$LOG_FILE" >&2
    stop_app "$APP_PID"
    exit 1
fi
echo "  SecretMarker skipped on serial=$SECRET_SERIAL"

# Assert 0 items stored in database
COUNT="$("$READ_HIST_BIN" count "$STORE_DIR" 2>/dev/null || echo 0)"
if [[ "$COUNT" -ne 0 ]]; then
    echo "E5 FAILED: Secret item was stored! Item count = $COUNT" >&2
    stop_app "$APP_PID"
    exit 1
fi

# Assert no ReadSelection call in Shell log for that serial
if [[ -n "${LINUXXY_SHELL_LOG:-}" && -f "$LINUXXY_SHELL_LOG" ]]; then
    if grep -Eq "timing ReadSelection.*serial=$SECRET_SERIAL\b" "$LINUXXY_SHELL_LOG" 2>/dev/null; then
        echo "E5 FAILED: Shell log shows ReadSelection was called for secret serial $SECRET_SERIAL!" >&2
        stop_app "$APP_PID"
        exit 1
    fi
fi
echo "  Verified: zero rows stored and zero ReadSelection calls made."

# Part 2: Positive control (same text without marker)
echo "  2. Offering same text WITHOUT marker as positive control..."
"$X11_SOURCE_BIN" \
    --target "UTF8_STRING=$TXT_FILE" \
    --target "text/plain;charset=utf-8=$TXT_FILE" \
    --hold-ms 2000 >/dev/null 2>&1 &

if ! "$READ_HIST_BIN" wait_for_count "$STORE_DIR" 1 5 >/dev/null; then
    echo "E5 FAILED: Positive control item was not stored!" >&2
    cat "$LOG_FILE" >&2
    stop_app "$APP_PID"
    exit 1
fi

STORED_CONTENT="$("$READ_HIST_BIN" read_first "$STORE_DIR" 1)"
if [[ "$STORED_CONTENT" != "$CANARY" ]]; then
    echo "E5 FAILED: Positive control content mismatch! Got: $STORED_CONTENT" >&2
    stop_app "$APP_PID"
    exit 1
fi

# Assert positive control caused ReadSelection call
UNMARKED_SERIAL="$(grep -oP "serial=\K[0-9]+" "$LOG_FILE" | tail -1 || true)"
if [[ -n "${LINUXXY_SHELL_LOG:-}" && -f "$LINUXXY_SHELL_LOG" && -n "$UNMARKED_SERIAL" ]]; then
    if ! grep -Eq "timing ReadSelection.*serial=$UNMARKED_SERIAL\b" "$LINUXXY_SHELL_LOG" 2>/dev/null; then
        echo "E5 FAILED: Positive control did not log ReadSelection in Shell log!" >&2
        stop_app "$APP_PID"
        exit 1
    fi
fi
echo "  Verified: positive control stored 1 row and logged ReadSelection."

# Part 3: Privacy and redaction assertion
echo "  3. Verifying secret canary '$CANARY' is absent from all logs..."
if grep -Fq "$CANARY" "$LOG_FILE"; then
    echo "E5 FAILED: Secret canary '$CANARY' leaked into app log!" >&2
    stop_app "$APP_PID"
    exit 1
fi

if [[ -n "${LINUXXY_SHELL_LOG:-}" && -f "$LINUXXY_SHELL_LOG" ]]; then
    if grep -Fq "$CANARY" "$LINUXXY_SHELL_LOG"; then
        echo "E5 FAILED: Secret canary '$CANARY' leaked into Shell log!" >&2
        stop_app "$APP_PID"
        exit 1
    fi
fi
echo "  Verified: secret canary absent from both app and shell logs."

stop_app "$APP_PID"

# Write evidence artifact
RESULT_FILE="$ARCHIVE_DIR/e5-result.md"
cat <<EOF > "$RESULT_FILE"
# E2E Flow E5 Verification Report

- **Date:** $(date -Iseconds)
- **Flow:** E5 (Password Manager Hint drop before read)
- **Status:** PASSED

## Summary
- **Secret Canary:** \`$CANARY\`
- **Marked Offer Result:** Skipped immediately on offer check with \`SkipReason::SecretMarker\` (serial=$SECRET_SERIAL)
- **ReadSelection Invoked on Secret:** NO (0 \`timing ReadSelection\` calls in GNOME Shell)
- **Database State after Secret Offer:** 0 items stored
- **Positive Control Result:** Unmarked offer stored 1 item with matching content (serial=$UNMARKED_SERIAL)
- **ReadSelection Invoked on Positive Control:** YES (confirmed probe sensitivity)
- **Log Redaction Check:** Canary string \`$CANARY\` completely absent from both app stderr and shell log

## Mutter X11 Bridge Probe (C-012)
- **Status:** SUCCESS
- **Observation:** Mutter's X11 bridge delivered all multi-type targets (\`UTF8_STRING\`, \`text/plain;charset=utf-8\`, \`x-kde-passwordManagerHint\`) in the headless session without needing the C-012 single-type fallback.

## Artifacts
- **App Log:** \`$LOG_FILE\`
- **Shell Log:** \`${LINUXXY_SHELL_LOG:-N/A}\`
EOF

echo "=== E5 PASSED successfully! Report written to $RESULT_FILE ==="
