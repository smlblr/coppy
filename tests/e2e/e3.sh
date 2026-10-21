#!/usr/bin/env bash
# E3 (PROJECT-PLAN §17.2, TASK-2.4.1): a screenshot-sized PNG is stored as image/png with the
# fallback title "Image · W×H" (§5.3; OCR is M3) and its row shows a thumbnail within 340 × image-max-height.
set -euo pipefail
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
source "$SCRIPT_DIR/lib.sh"

TMP_DIR="$(mktemp -d -t linuxxy-e3.XXXXXX)"
APP_PID=""
cleanup() { stop_app "$APP_PID"; settings_restore; rm -rf "$TMP_DIR"; }
trap cleanup EXIT
fail() { echo "E3 FAILED: $1" >&2; exit 1; }

RESULTS="$ARCHIVE_DIR/e3-result.md"
printf '# E3 — image copy — %s\n\n' "$(date -Iseconds)" >"$RESULTS"
DATA="$TMP_DIR/data"
STORE="$DATA/linuxxy"
APP_PID="$(start_app "$DATA" "$TMP_DIR/app.log")"

make_png 1920 1080 "$TMP_DIR/screenshot.png"
set_clipboard_file "image/png" "$TMP_DIR/screenshot.png"
wait_for_count "$STORE" 1 || fail "the image was not stored"
IFS=$'\t' read -r id _pin _n title mimes <<<"$(store_types "$STORE")"
[[ "$mimes" == "image/png" ]] || fail "stored types $mimes, expected image/png"
WANT="Image · 1920×1080"
[[ "$title" == "$WANT" ]] || fail "title \"$title\", expected \"$WANT\""
echo "- stored id=$id types=$mimes title=\"$title\" ($(stat -c %s "$TMP_DIR/screenshot.png") bytes)" >>"$RESULTS"
stop_app "$APP_PID"
APP_PID=""

run_loop e3 "$RESULTS" "$STORE" LINUXXY_E2E_E3_TITLE="$WANT" || fail "the loop test failed (see $ARCHIVE_DIR/loop-e3.log)"
echo "  E3 passed: $RESULTS"
