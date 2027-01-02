#!/usr/bin/env bash
# Round trip (PROJECT-PLAN §1.6 item 6, TASK-2.4.1): text, rich text, image and files are captured
# by the real app, selected in the popup, and every type the shell then offers is byte-compared
# with the store (§4.3 aliases with their source type's bytes).
set -euo pipefail
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
source "$SCRIPT_DIR/lib.sh"

TMP_DIR="$(mktemp -d -t coppy-roundtrip.XXXXXX)"
APP_PID=""
cleanup() { stop_app "$APP_PID"; settings_restore; rm -rf "$TMP_DIR"; }
trap cleanup EXIT
fail() { echo "ROUNDTRIP FAILED: $1" >&2; exit 1; }

RESULTS="$ARCHIVE_DIR/roundtrip-result.md"
printf '# Round trip — %s\n\n' "$(date -Iseconds)" >"$RESULTS"
DATA="$TMP_DIR/data"
STORE="$DATA/coppy"
APP_PID="$(start_app "$DATA" "$TMP_DIR/app.log")"

printf 'round trip — plain text ✓' >"$TMP_DIR/plain.txt"
set_clipboard_file "text/plain;charset=utf-8" "$TMP_DIR/plain.txt"
wait_for_count "$STORE" 1 || fail "the text copy was not stored"

printf 'rich text, bold part' >"$TMP_DIR/rich.txt"
printf '<meta charset="utf-8"><p>rich text, <b>bold part</b></p>' >"$TMP_DIR/rich.html"
offer_types "text/html=$TMP_DIR/rich.html" "UTF8_STRING=$TMP_DIR/rich.txt" "text/plain;charset=utf-8=$TMP_DIR/rich.txt"
wait_for_count "$STORE" 2 || fail "the rich-text copy was not stored"

make_png 64 48 "$TMP_DIR/image.png"
set_clipboard_file "image/png" "$TMP_DIR/image.png"
wait_for_count "$STORE" 3 || fail "the image copy was not stored"

printf 'file:///tmp/coppy-a.txt\r\nfile:///tmp/coppy%%20b.txt\r\n' >"$TMP_DIR/uris.txt"
printf 'copy\nfile:///tmp/coppy-a.txt\nfile:///tmp/coppy%%20b.txt' >"$TMP_DIR/gnome.txt"
offer_types "text/uri-list=$TMP_DIR/uris.txt" "x-special/gnome-copied-files=$TMP_DIR/gnome.txt"
wait_for_count "$STORE" 4 || fail "the files copy was not stored"

{ echo '## Stored (id, pin, copies, title, types)'; echo; echo '```'; store_types "$STORE"; echo '```'; echo; echo '## Read back through the shell after selection'; echo; } >>"$RESULTS"
stop_app "$APP_PID"
APP_PID=""

# KWin 6.3 starts XWayland at its first client and never tells it of a selection taken before that.
[[ "${COPPY_DESKTOP:-gnome}" != kde ]] || "$X11_SOURCE_BIN" --read UTF8_STRING >/dev/null 2>&1 || true
run_loop roundtrip "$RESULTS" "$STORE" || fail "the loop test failed (see $ARCHIVE_DIR/loop-roundtrip.log)"
echo "  Round trip passed: $RESULTS"
