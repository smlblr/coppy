#!/usr/bin/env bash
# E2E Flow E5: a secret-marked copy is dropped before any byte is read, stores nothing and leaks
# nothing into the logs; the same offer without the marker is read and stored (positive control).
# Serials and offered types come from the SelectionChanged signals on the bus, so every assertion
# names the copy it is about (Phase-1.3 test review, findings 1 and 2).
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
source "$SCRIPT_DIR/lib.sh"

# KDE (TASK-5.1.4): the offers come from kde-source over data control; the app's own debug lines name
# each selection's serial with its types and each `receive`, in place of the bus and the shell log.
if [[ "${COPPY_DESKTOP:-gnome}" == kde ]]; then
    echo "=== Running E2E Flow E5 on KWin (secret marker drops the copy before any receive) ==="
    TMP_DIR="$(mktemp -d -t coppy-e5.XXXXXX)"
    trap 'rm -rf "$TMP_DIR"' EXIT
    DATA_DIR="$TMP_DIR/e5_data"
    LOG_FILE="$TMP_DIR/e5_app.log"
    STORE_DIR="$DATA_DIR/coppy"
    CANARY="E5-SECRET-4711"
    HINT="x-kde-passwordManagerHint"
    fail() {
        echo "E5 FAILED: $1" >&2
        stop_app "${APP_PID:-}"
        exit 1
    }
    selection_serial() {
        local line
        if [[ "$1" == with ]]; then
            line="$(grep -F 'coppy: timing selection serial=' "$LOG_FILE" | grep -F "\"$HINT\"" | tail -1 || true)"
        else
            line="$(grep -F 'coppy: timing selection serial=' "$LOG_FILE" | grep -F '"text/plain"' | grep -vF "\"$HINT\"" | tail -1 || true)"
        fi
        sed -nE 's/.*timing selection serial=([0-9]+) .*/\1/p' <<<"$line"
    }
    receive_lines_for() {
        grep -cE "coppy: timing receive serial=$1 " "$LOG_FILE" || true
    }

    APP_PID="$(start_app "$DATA_DIR" "$LOG_FILE")"
    echo "  App started with PID $APP_PID"
    TXT_FILE="$TMP_DIR/secret.txt"
    printf '%s' "$CANARY" >"$TXT_FILE"

    echo "  1. Offering text/plain with $HINT (KeePassXC's offer)..."
    "$KDE_SOURCE_BIN" --type "text/plain=$TXT_FILE" --type "$HINT=$TXT_FILE" --hold-ms 4000 >/dev/null 2>&1 &
    for _ in $(seq 1 100); do
        grep -Fq "SecretMarker" "$LOG_FILE" && break
        sleep 0.05
    done
    grep -Fq "SecretMarker" "$LOG_FILE" || fail "the app did not log a SecretMarker skip"
    SECRET_SERIAL="$(selection_serial with)"
    [[ -n "$SECRET_SERIAL" ]] || fail "no selection line carrying $HINT"
    COUNT="$("$READ_HIST_BIN" count "$STORE_DIR")" || fail "cannot count stored items"
    [[ "$COUNT" -eq 0 ]] || fail "the secret was stored ($COUNT items)"
    SECRET_READS="$(receive_lines_for "$SECRET_SERIAL")"
    [[ "$SECRET_READS" -eq 0 ]] || fail "receive ran $SECRET_READS time(s) for the secret serial $SECRET_SERIAL"
    echo "  Verified: zero rows and zero receive calls for serial $SECRET_SERIAL."

    echo "  2. The same text without the marker (positive control)..."
    "$KDE_SOURCE_BIN" --type "text/plain=$TXT_FILE" --hold-ms 4000 >/dev/null 2>&1 &
    "$READ_HIST_BIN" wait_for_count "$STORE_DIR" 1 5 >/dev/null || fail "the positive control was not stored"
    STORED_CONTENT="$("$READ_HIST_BIN" read_first "$STORE_DIR" 1)" || fail "cannot read the stored item"
    [[ "$STORED_CONTENT" == "$CANARY" ]] || fail "positive control content mismatch"
    UNMARKED_SERIAL="$(selection_serial without)"
    [[ -n "$UNMARKED_SERIAL" && "$UNMARKED_SERIAL" -gt "$SECRET_SERIAL" ]] || fail "no unmarked selection after serial $SECRET_SERIAL"
    UNMARKED_READS="$(receive_lines_for "$UNMARKED_SERIAL")"
    [[ "$UNMARKED_READS" -ge 1 ]] || fail "no receive logged for the positive control serial $UNMARKED_SERIAL"
    echo "  Verified: serial $UNMARKED_SERIAL stored 1 row after $UNMARKED_READS receive call(s)."

    echo "  3. The canary never reaches a log or the store outside the control row..."
    grep -Fq "$CANARY" "$LOG_FILE" && fail "the canary leaked into the app log"
    FINAL_COUNT="$("$READ_HIST_BIN" count "$STORE_DIR")" || fail "cannot count stored items"
    [[ "$FINAL_COUNT" -eq 1 ]] || fail "the store holds $FINAL_COUNT items, not only the control row"
    stop_app "$APP_PID"
    cp "$LOG_FILE" "$ARCHIVE_DIR/e5-app.log"
    cat <<EOF >"$ARCHIVE_DIR/e5-result.md"
# E2E Flow E5 Verification Report (KWin, ${COPPY_TARGET:-})

- **Date:** $(date -Iseconds)
- **Flow:** E5 (password-manager marker drops the copy before any receive)
- **Status:** PASSED

## Summary
- **Secret canary:** \`$CANARY\`
- **Marked offer:** serial $SECRET_SERIAL, \`text/plain\` + \`$HINT\` from \`kde-source\` → \`SecretMarker\`; rows stored: $COUNT; \`timing receive serial=$SECRET_SERIAL\` lines: $SECRET_READS
- **Positive control (no marker):** serial $UNMARKED_SERIAL → 1 row with the canary text; \`timing receive serial=$UNMARKED_SERIAL\` lines: $UNMARKED_READS
- **Log redaction:** the canary is absent from the app log

## Artifacts
- \`e5-app.log\`, \`kwin_e5.log\`
EOF
    echo "=== E5 PASSED on KWin ==="
    exit 0
fi

echo "=== Running E2E Flow E5 (Password/Secret marker drop before read) ==="
TMP_DIR="$(mktemp -d -t coppy-e5.XXXXXX)"
MONITOR_PID=""
cleanup() {
    [[ -n "$MONITOR_PID" ]] && kill "$MONITOR_PID" 2>/dev/null
    rm -rf "$TMP_DIR"
}
trap cleanup EXIT

: "${COPPY_SHELL_LOG:?E5 needs the harness shell log}"
[[ -f "$COPPY_SHELL_LOG" ]] || { echo "E5 FAILED: shell log $COPPY_SHELL_LOG missing" >&2; exit 1; }
[[ "${COPPY_DEBUG_TIMING:-}" == "1" ]] || { echo "E5 FAILED: COPPY_DEBUG_TIMING=1 is required for the read probe" >&2; exit 1; }

DATA_DIR="$TMP_DIR/e5_data"
LOG_FILE="$TMP_DIR/e5_app.log"
MONITOR_LOG="$TMP_DIR/e5_signals.log"
STORE_DIR="$DATA_DIR/coppy"
CANARY="E5-SECRET-4711"
HINT="x-kde-passwordManagerHint"

fail() {
    echo "E5 FAILED: $1" >&2
    stop_app "${APP_PID:-}"
    exit 1
}

# The serial of the newest SelectionChanged whose type list matches (or, with "!", excludes) $1.
serial_of_offer() {
    local want="$1" line
    if [[ "$want" == !* ]]; then
        line="$(grep -F 'SelectionChanged' "$MONITOR_LOG" | grep -F "'UTF8_STRING'" | grep -vF "'${want#!}'" | tail -1 || true)"
    else
        line="$(grep -F 'SelectionChanged' "$MONITOR_LOG" | grep -F "'$want'" | tail -1 || true)"
    fi
    sed -nE 's/.*\(uint64 ([0-9]+),.*/\1/p' <<<"$line"
}

wait_for_offer() {
    local want="$1" serial=""
    for _ in $(seq 1 100); do
        serial="$(serial_of_offer "$want")"
        [[ -n "$serial" ]] && { echo "$serial"; return 0; }
        sleep 0.05
    done
    return 1
}

read_lines_for() {
    grep -cE "timing ReadSelection serial=$1 " "$COPPY_SHELL_LOG" || true
}

gdbus monitor --session --dest io.github.smlblr.Coppy.GnomeBridge >"$MONITOR_LOG" 2>&1 &
MONITOR_PID=$!

APP_PID="$(start_app "$DATA_DIR" "$LOG_FILE")"
echo "  App started with PID $APP_PID"

TXT_FILE="$TMP_DIR/secret.txt"
printf '%s' "$CANARY" >"$TXT_FILE"

# Part 1: the marked offer.
echo "  1. Offering selection with $HINT marker..."
"$X11_SOURCE_BIN" \
    --target "UTF8_STRING=$TXT_FILE" \
    --target "text/plain;charset=utf-8=$TXT_FILE" \
    --target "$HINT=$TXT_FILE" \
    --hold-ms 2000 >/dev/null 2>&1 &

SECRET_SERIAL="$(wait_for_offer "$HINT")" || fail "no SelectionChanged carrying $HINT was seen (C-012 probe failed)"
SECRET_LINE="$(grep -F 'SelectionChanged' "$MONITOR_LOG" | grep -F "(uint64 $SECRET_SERIAL," | tail -1)"
for t in UTF8_STRING "text/plain;charset=utf-8" "$HINT"; do
    grep -qF "'$t'" <<<"$SECRET_LINE" || fail "the X11 offer reached the bridge without '$t': $SECRET_LINE"
done
OFFERED_TYPES="$(sed -nE "s/.*'clipboard', (\[[^]]*\]).*/\1/p" <<<"$SECRET_LINE")"

for _ in $(seq 1 100); do
    grep -Fq "SecretMarker" "$LOG_FILE" && break
    sleep 0.05
done
grep -Fq "SecretMarker" "$LOG_FILE" || fail "the app did not log a SecretMarker skip"
echo "  SecretMarker skip for serial $SECRET_SERIAL; offered $OFFERED_TYPES"

COUNT="$("$READ_HIST_BIN" count "$STORE_DIR")" || fail "cannot count stored items"
[[ "$COUNT" -eq 0 ]] || fail "the secret was stored ($COUNT items)"
SECRET_READS="$(read_lines_for "$SECRET_SERIAL")"
[[ "$SECRET_READS" -eq 0 ]] || fail "ReadSelection ran $SECRET_READS time(s) for the secret serial $SECRET_SERIAL"
echo "  Verified: zero rows and zero ReadSelection calls for serial $SECRET_SERIAL."

# Part 2: the same text without the marker must be read and stored, or Part 1 proved nothing.
echo "  2. Offering same text WITHOUT marker as positive control..."
"$X11_SOURCE_BIN" \
    --target "UTF8_STRING=$TXT_FILE" \
    --target "text/plain;charset=utf-8=$TXT_FILE" \
    --hold-ms 2000 >/dev/null 2>&1 &

"$READ_HIST_BIN" wait_for_count "$STORE_DIR" 1 5 >/dev/null || fail "the positive control was not stored"
STORED_CONTENT="$("$READ_HIST_BIN" read_first "$STORE_DIR" 1)" || fail "cannot read the stored item"
[[ "$STORED_CONTENT" == "$CANARY" ]] || fail "positive control content mismatch"
UNMARKED_SERIAL="$(serial_of_offer "!$HINT")"
[[ -n "$UNMARKED_SERIAL" && "$UNMARKED_SERIAL" -gt "$SECRET_SERIAL" ]] || fail "no unmarked SelectionChanged after serial $SECRET_SERIAL"
UNMARKED_READS="$(read_lines_for "$UNMARKED_SERIAL")"
[[ "$UNMARKED_READS" -ge 1 ]] || fail "no ReadSelection logged for the positive control serial $UNMARKED_SERIAL"
echo "  Verified: serial $UNMARKED_SERIAL stored 1 row after $UNMARKED_READS ReadSelection call(s)."

# Part 3: the canary never reaches a log.
echo "  3. Verifying secret canary '$CANARY' is absent from all logs..."
grep -Fq "$CANARY" "$LOG_FILE" && fail "the canary leaked into the app log"
grep -Fq "$CANARY" "$COPPY_SHELL_LOG" && fail "the canary leaked into the shell log"
echo "  Verified: secret canary absent from both app and shell logs."

stop_app "$APP_PID"
cp "$LOG_FILE" "$ARCHIVE_DIR/e5-app.log"
cp "$MONITOR_LOG" "$ARCHIVE_DIR/e5-signals.log"

RESULT_FILE="$ARCHIVE_DIR/e5-result.md"
cat <<EOF >"$RESULT_FILE"
# E2E Flow E5 Verification Report

- **Date:** $(date -Iseconds)
- **Flow:** E5 (password-manager marker drops the copy before any read)
- **Status:** PASSED

## Summary
- **Secret canary:** \`$CANARY\`
- **Marked offer:** serial $SECRET_SERIAL, offered \`$OFFERED_TYPES\` → app logged \`SecretMarker\`; rows stored: $COUNT; \`timing ReadSelection serial=$SECRET_SERIAL\` lines: $SECRET_READS
- **Positive control (no marker):** serial $UNMARKED_SERIAL → 1 row with the canary text; \`timing ReadSelection serial=$UNMARKED_SERIAL\` lines: $UNMARKED_READS
- **Log redaction:** the canary is absent from the app log and the shell log

## Mutter X11 bridge probe (C-012)
The marked offer came from \`x11-source\` under XWayland and reached \`SelectionChanged\` as \`$OFFERED_TYPES\` (measured from the bus, \`e5-signals.log\`).

## Artifacts
- \`e5-app.log\`, \`e5-signals.log\`, \`shell_e5.log\`
EOF

echo "=== E5 PASSED successfully! Report written to $RESULT_FILE ==="
