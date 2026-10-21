#!/usr/bin/env bash
# E7 (PROJECT-PLAN §17.2, TASK-2.4.1): Alt+P pins with a random letter, Ctrl+⟨letter⟩ copies the pin,
# Alt+⟨letter⟩ pastes it, Ctrl+1…9 select the first nine unpinned rows (§5.5, §5.7).
set -euo pipefail
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
source "$SCRIPT_DIR/lib.sh"

TMP_DIR="$(mktemp -d -t linuxxy-e7.XXXXXX)"
APP_PID=""
cleanup() { stop_app "$APP_PID"; settings_restore; rm -rf "$TMP_DIR"; }
trap cleanup EXIT
fail() { echo "E7 FAILED: $1" >&2; exit 1; }

RESULTS="$ARCHIVE_DIR/e7-result.md"
printf '# E7 — pins, letters and numbers — %s\n\n' "$(date -Iseconds)" >"$RESULTS"
DATA="$TMP_DIR/data"
STORE="$DATA/linuxxy"
APP_PID="$(start_app "$DATA" "$TMP_DIR/app.log")"
for i in $(seq -w 1 12); do
    set_clipboard_text "text/plain;charset=utf-8" "e7 item $i"
    wait_for_count "$STORE" "$((10#$i))" || fail "copy $i was not stored"
done
stop_app "$APP_PID"
APP_PID=""

run_loop e7 "$RESULTS" "$STORE" || fail "the loop test failed (see $ARCHIVE_DIR/loop-e7.log)"
{ echo; echo '## Store after the flow'; echo; echo '```'; store_types "$STORE"; echo '```'; } >>"$RESULTS"
echo "  E7 passed: $RESULTS"
