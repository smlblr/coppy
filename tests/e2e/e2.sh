#!/usr/bin/env bash
# E2 (PROJECT-PLAN §17.2, TASK-2.4.1): Firefox's and Chrome's rich-text offers (the type lists a
# live copy logged, TASK-1.1.1 evidence 2026-10-14) store text/html and plain text; Alt+Shift+Return
# offers plain text only and pastes with the terminal combo into a terminal.
set -euo pipefail
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
source "$SCRIPT_DIR/lib.sh"

TMP_DIR="$(mktemp -d -t linuxxy-e2.XXXXXX)"
APP_PID=""
cleanup() { stop_app "$APP_PID"; settings_restore; rm -rf "$TMP_DIR"; }
trap cleanup EXIT
fail() { echo "E2 FAILED: $1" >&2; exit 1; }

RESULTS="$ARCHIVE_DIR/e2-result.md"
printf '# E2 — rich text from Firefox and Chrome — %s\n\n' "$(date -Iseconds)" >"$RESULTS"
DATA="$TMP_DIR/data"
STORE="$DATA/linuxxy"
APP_PID="$(start_app "$DATA" "$TMP_DIR/app.log")"

FIREFOX_TYPES=(text/x-moz-url-priv text/plain "text/plain;charset=utf-8" STRING TEXT COMPOUND_TEXT UTF8_STRING text/_moz_htmlinfo text/_moz_htmlcontext text/html)
CHROME_TYPES=(text/html STRING chromium/x-source-url TEXT "text/plain;charset=utf-8" chromium/x-internal-source-rfh-token UTF8_STRING text/plain)

offer_browser() {
    local name="$1" n=0 mime file pairs=()
    shift
    printf '%s plain text' "$name" >"$TMP_DIR/$name.txt"
    printf '<meta charset="utf-8"><p>%s <b>rich</b> text</p>' "$name" >"$TMP_DIR/$name.html"
    printf 'browser-private-%s' "$name" >"$TMP_DIR/$name.other"
    for mime in "$@"; do
        case "$mime" in
            text/html) file="$TMP_DIR/$name.html" ;;
            text/plain* | STRING | TEXT | UTF8_STRING | COMPOUND_TEXT) file="$TMP_DIR/$name.txt" ;;
            *) file="$TMP_DIR/$name.other" ;;
        esac
        pairs+=("$mime=$file")
        n=$((n + 1))
    done
    offer_x11 "${pairs[@]}"
    echo "- $name offer: $n types: $*" >>"$RESULTS"
}

offer_browser firefox "${FIREFOX_TYPES[@]}"
wait_for_count "$STORE" 1 || fail "the Firefox copy was not stored"
sleep 0.3
offer_browser chrome "${CHROME_TYPES[@]}"
wait_for_count "$STORE" 2 || fail "the Chrome copy was not stored"

TYPES="$(store_types "$STORE")"
while IFS=$'\t' read -r id _pin _n title mimes; do
    for want in text/html "text/plain;charset=utf-8"; do
        [[ ",$mimes," == *",$want,"* ]] || fail "item $id ($title) lacks $want: $mimes"
    done
    echo "- stored id=$id title=\"$title\" types=$mimes" >>"$RESULTS"
done <<<"$TYPES"
stop_app "$APP_PID"
APP_PID=""

echo >>"$RESULTS"
run_loop e2 "$RESULTS" "$STORE" || fail "the loop test failed (see $ARCHIVE_DIR/loop-e2.log)"
echo "  E2 passed: $RESULTS"
