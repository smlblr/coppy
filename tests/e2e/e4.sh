#!/usr/bin/env bash
# E4 (PROJECT-PLAN §17.2, TASK-2.4.1): a Files-style copy stores text/uri-list only (C-009) and
# selecting it offers x-special/gnome-copied-files and application/x-kde-cutselection beside it.
# Pasting into Files itself is live (MANUAL-CHECKS / live sitting).
set -euo pipefail
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
source "$SCRIPT_DIR/lib.sh"

TMP_DIR="$(mktemp -d -t linuxxy-e4.XXXXXX)"
APP_PID=""
cleanup() { stop_app "$APP_PID"; settings_restore; rm -rf "$TMP_DIR"; }
trap cleanup EXIT
fail() { echo "E4 FAILED: $1" >&2; exit 1; }

RESULTS="$ARCHIVE_DIR/e4-result.md"
printf '# E4 — files copy — %s\n\n' "$(date -Iseconds)" >"$RESULTS"
DATA="$TMP_DIR/data"
STORE="$DATA/linuxxy"
APP_PID="$(start_app "$DATA" "$TMP_DIR/app.log")"

printf 'file:///tmp/e4/report.pdf\r\nfile:///tmp/e4/photo%%201.jpg\r\n' >"$TMP_DIR/uris.txt"
printf 'copy\nfile:///tmp/e4/report.pdf\nfile:///tmp/e4/photo%%201.jpg' >"$TMP_DIR/gnome.txt"
offer_x11 "text/uri-list=$TMP_DIR/uris.txt" "x-special/gnome-copied-files=$TMP_DIR/gnome.txt"
wait_for_count "$STORE" 1 || fail "the files copy was not stored"
IFS=$'\t' read -r id _pin _n title mimes <<<"$(store_types "$STORE")"
[[ "$mimes" == "text/uri-list" ]] || fail "stored types $mimes, expected text/uri-list only"
echo "- stored id=$id types=$mimes title=\"$title\"" >>"$RESULTS"
stop_app "$APP_PID"
APP_PID=""

run_loop e4 "$RESULTS" "$STORE" || fail "the loop test failed (see $ARCHIVE_DIR/loop-e4.log)"
echo "  E4 passed: $RESULTS"
