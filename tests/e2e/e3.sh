#!/usr/bin/env bash
# E3 (PROJECT-PLAN §17.2, TASK-2.4.1, TASK-3.4.4): a screenshot-sized PNG is stored as image/png with
# the fallback title "Image · W×H" and its row shows a thumbnail within 340 × image-max-height; a PNG
# of rendered text gets its recognised text as title (a search finds it, *Copy text* serves it); with
# `tesseract` off PATH the fallback title stays and the worker leaves the item pending.
set -euo pipefail
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
source "$SCRIPT_DIR/lib.sh"

TMP_DIR="$(mktemp -d -t coppy-e3.XXXXXX)"
APP_PID=""
cleanup() { stop_app "$APP_PID"; settings_restore; rm -rf "$TMP_DIR"; }
trap cleanup EXIT
fail() { echo "E3 FAILED: $1" >&2; exit 1; }

RESULTS="$ARCHIVE_DIR/e3-result.md"
printf '# E3 — image copy — %s\n\n' "$(date -Iseconds)" >"$RESULTS"
DATA="$TMP_DIR/data"
STORE="$DATA/coppy"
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

run_loop e3 "$RESULTS" "$STORE" COPPY_E2E_E3_TITLE="$WANT" || fail "the loop test failed (see $ARCHIVE_DIR/loop-e3.log)"

# --- The OCR half (TASK-3.4.4; MANUAL-SETUP MS-02 installs tesseract) -------------------------
ocr_rows() { "$READ_HIST_BIN" ocr "$1"; }
printf '\n## OCR half\n\n' >>"$RESULTS"
recognised() {
echo "- tesseract $(tesseract --version 2>&1 | head -n 1 | cut -d' ' -f2)" >>"$RESULTS"
CANARY="COPPY OCR CANARY 2026"
gjs -m "$REPO_ROOT/tests/support/render-text.js" "$TMP_DIR/canary.png" 1920 1080 "$CANARY" || fail "the canary PNG was not rendered"

DATA_OCR="$TMP_DIR/data-ocr"
STORE_OCR="$DATA_OCR/coppy"
APP_PID="$(start_app "$DATA_OCR" "$TMP_DIR/app-ocr.log")"
set_clipboard_file "image/png" "$TMP_DIR/canary.png"
wait_for_count "$STORE_OCR" 1 || fail "the canary image was not stored"
state=0
for _ in $(seq 1 200); do
    IFS=$'\t' read -r ocr_id state ocr_title <<<"$(ocr_rows "$STORE_OCR" | head -n 1)"
    [[ "$state" == 1 ]] && break
    sleep 0.1
done
[[ "$state" == 1 ]] || fail "ocr_state is $state after 20 s, expected 1 (title \"$ocr_title\")"
for word in COPPY OCR CANARY 2026; do
    [[ "${ocr_title^^}" == *"$word"* ]] || fail "the recognised title \"$ocr_title\" lacks $word"
done
echo "- ocr id=$ocr_id ocr_state=$state title=\"$ocr_title\" (canary: $CANARY)" >>"$RESULTS"
stop_app "$APP_PID"
APP_PID=""
run_loop e3ocr "$RESULTS" "$STORE_OCR" COPPY_E2E_E3_OCR_WORD=CANARY || fail "the OCR loop test failed (see $ARCHIVE_DIR/loop-e3ocr.log)"
}
if command -v tesseract >/dev/null; then
    recognised
elif [[ "${COPPY_DESKTOP:-gnome}" == kde ]]; then
    skipped "$RESULTS" "the recognised title" "this KDE image has no tesseract; the other KDE target runs it"
else
    fail "tesseract is not installed (apt install tesseract-ocr)"
fi

# Without tesseract on PATH: the fallback title stays, the item stays pending, SCR-10 would say Off.
SHIM="$TMP_DIR/shim"
mkdir -p "$SHIM"
for tool in /usr/bin/*; do
    [[ "${tool##*/}" == tesseract* ]] || ln -s "$tool" "$SHIM/${tool##*/}"
done
PATH="$SHIM" command -v tesseract >/dev/null && fail "the PATH shim still finds tesseract"
DATA_OFF="$TMP_DIR/data-off"
STORE_OFF="$DATA_OFF/coppy"
APP_PID="$(PATH="$SHIM" start_app "$DATA_OFF" "$TMP_DIR/app-off.log")"
make_png 1920 1080 "$TMP_DIR/second.png" || fail "the second PNG was not rendered"
set_clipboard_file "image/png" "$TMP_DIR/second.png"
wait_for_count "$STORE_OFF" 1 || fail "the second image was not stored"
sleep 4
IFS=$'\t' read -r off_id off_state off_title <<<"$(ocr_rows "$STORE_OFF" | head -n 1)"
[[ "$off_state" == 0 ]] || fail "without tesseract ocr_state is $off_state, expected 0"
[[ "$off_title" == "Image · 1920×1080" ]] || fail "without tesseract the title is \"$off_title\""
echo "- no tesseract on PATH: id=$off_id ocr_state=$off_state title=\"$off_title\" (SCR-10's Off row: popup_ui_preferences_advanced)" >>"$RESULTS"
stop_app "$APP_PID"
APP_PID=""
echo "  E3 passed: $RESULTS"
