#!/usr/bin/env bash
# E8 (PROJECT-PLAN §17.2, TASK-2.4.1): history-size trims on add and at start-up and never a pin
# (§5.4); each sort-by mode and pin-to top/bottom give §5.5's order as the popup lists it. The
# expected orders below are worked out by hand from the copy sequence, never by core::order.
set -euo pipefail
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
source "$SCRIPT_DIR/lib.sh"

TMP_DIR="$(mktemp -d -t linuxxy-e8.XXXXXX)"
APP_PID=""
cleanup() { stop_app "$APP_PID"; settings_restore; rm -rf "$TMP_DIR"; }
trap cleanup EXIT
fail() { echo "E8 FAILED: $1" >&2; exit 1; }

RESULTS="$ARCHIVE_DIR/e8-result.md"
printf '# E8 — history size, sort modes, pin side — %s\n\n' "$(date -Iseconds)" >"$RESULTS"
DATA="$TMP_DIR/data"
STORE="$DATA/linuxxy"
[[ -x "$FIXTURE_BIN" ]] || fail "linuxxy-fixture not built"
"$FIXTURE_BIN" --dir "$STORE" --items 0 --pins 2 >/dev/null

unpinned() { store_types "$STORE" | awk -F'\t' '$2 == "-" {print $4}' | paste -sd' ' -; }
pins() { store_types "$STORE" | awk -F'\t' '$2 != "-" {print $4}'; }
copies_of() { store_types "$STORE" | awk -F'\t' -v t="$1" '$4 == t {print $3}'; }
# A re-copy merges into the existing row: wait for its copy count to rise, not for the title.
copy() {
    local before
    before="$(copies_of "$1")"
    set_clipboard_text "text/plain;charset=utf-8" "$1"
    for _ in $(seq 1 100); do
        [[ "$(copies_of "$1")" -gt "${before:-0}" ]] && return 0
        sleep 0.05
    done
    fail "copy \"$1\" was not stored"
}
expect_unpinned() {
    local got
    got="$(unpinned)"
    [[ "$got" == "$1" ]] || fail "$2: unpinned \"$got\", expected \"$1\""
    echo "- $2: unpinned = $got; pins = $(pins | wc -l)" >>"$RESULTS"
}

echo '## Trimming (§5.4)' >>"$RESULTS"
settings_set history-size 5
APP_PID="$(start_app "$DATA" "$TMP_DIR/app.log")"
for i in 1 2 3 4 5 6 7 8; do copy "e8-0$i"; sleep 0.1; done
sleep 0.3
expect_unpinned "e8-04 e8-05 e8-06 e8-07 e8-08" "history-size=5 after 8 copies"
[[ "$(pins | wc -l)" -eq 2 ]] || fail "a pin was trimmed"

settings_set history-size 3
sleep 1
expect_unpinned "e8-04 e8-05 e8-06 e8-07 e8-08" "lowered to 3, before the next copy (no observer, §5.4)"
copy "e8-09"
sleep 0.3
expect_unpinned "e8-07 e8-08 e8-09" "lowered to 3, after the next copy"

stop_app "$APP_PID"
settings_set history-size 2
APP_PID="$(start_app "$DATA" "$TMP_DIR/app2.log")"
sleep 0.5
expect_unpinned "e8-08 e8-09" "lowered to 2, after a restart"

# Copy sequence A B C A D B: last-copied B D A C; first-copied D C B A; copies A=2 B=2 C=1 D=1.
settings_set history-size 10
for t in e8-A e8-B e8-C e8-A e8-D e8-B; do copy "$t"; sleep 0.2; done
sleep 0.3
{ echo; echo '## Store before the order cases'; echo; echo '```'; store_types "$STORE"; echo '```'; echo; echo '## Order as the popup lists it (§5.5)'; echo; } >>"$RESULTS"
stop_app "$APP_PID"
APP_PID=""

mapfile -t PINS < <(pins)
PIN_TOP="${PINS[0]}|${PINS[1]}"
order_case() {
    local sort="$1" side="$2" body="$3" expect
    settings_set sort-by "$sort"
    settings_set pin-to "$side"
    if [[ "$side" == top ]]; then expect="$PIN_TOP|$body"; else expect="$body|$PIN_TOP"; fi
    run_loop e8 "$RESULTS" "$STORE" LINUXXY_E2E_CASE="sort-by=$sort pin-to=$side" LINUXXY_E2E_EXPECT="$expect" \
        || fail "order sort-by=$sort pin-to=$side (see $ARCHIVE_DIR/loop-e8.log)"
}
order_case last-copied-at top "e8-B|e8-D|e8-A|e8-C|e8-09|e8-08"
order_case first-copied-at top "e8-D|e8-C|e8-B|e8-A|e8-09|e8-08"
# Ties fall to the newer row (§5.5): B before A, then D, C, 09, 08.
order_case number-of-copies top "e8-B|e8-A|e8-D|e8-C|e8-09|e8-08"
order_case last-copied-at bottom "e8-B|e8-D|e8-A|e8-C|e8-09|e8-08"
echo "  E8 passed: $RESULTS"
