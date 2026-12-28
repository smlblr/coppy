#!/usr/bin/env bash
# Headless round-trip check for GnomeBridge1's popup members (TASK-2.2.1).
# Proves ShortcutActivated, PresentPopup and PopupMoved under headless gnome-shell with
# coppy-test-source: acceptance criteria 5 (a-h) and 6 (zero jump at 2x and 1.25x).
# Criterion 9 (TASK-3.2.4-R3) proves the panel button: SetPanelIcon, the three clicks, the menu rows.
# Criterion 8 (TASK-3.1.1) proves FocusTarget and WriteSelection: cases a-g and the 1 MiB RSS;
# TASK-3.1.1-R1 adds 8h-8i (any app window refused by pid; the popup by identity while the pid is unknown).
set -euo pipefail
source "$(dirname "$(realpath "${BASH_SOURCE[0]}")")/target-exec.sh"; coppy_desktop_gate gnome-only "popup placement through the GNOME Shell bridge; KDE placement is Phase-5.2"; coppy_reexec_in_target "$(realpath "$0")" "$@"

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"

TMP_DIR="$(mktemp -d -t coppy-popup-check.XXXXXX)"
cleanup() {
    rm -rf "$TMP_DIR" 2>/dev/null || true
}
trap cleanup EXIT INT TERM

SHELL_LOG="$TMP_DIR/shell.log"

# The expected-rect helper: placement.js itself computes what the extension should do, so this
# check cannot drift from the product's arithmetic (unit tests pin the arithmetic itself).
cat > "$TMP_DIR/expected.js" <<'EOF'
import {computePopupPosition} from 'file://__REPO__/gnome-extension/coppy@smlblr.github.io/placement.js';
const input = JSON.parse(ARGV[0]);
const p = computePopupPosition(input);
print(`${p.x},${p.y}`);
EOF


cat > "$TMP_DIR/inner.sh" <<'INNER'
set -euo pipefail
REPO_ROOT="__REPO__"
SHELL_MAJOR="$(gnome-shell --version | awk '{split($3, v, "."); print v[1]}')"
TEST_DIR="__TMP__/inner"
mkdir -p "$TEST_DIR"
CLIENT_JS="$REPO_ROOT/tests/support/popup-client.js"
EXPECTED_JS="__TMP__/expected.js"
SCALE_JS="$REPO_ROOT/tests/support/monitor-scale.js"

TS_DEST="io.github.smlblr.CoppyTestSource"
TS_OBJ="/io/github/smlblr/CoppyTestSource"
TS_IFACE="io.github.smlblr.CoppyTestSource1"

fail() {
    echo "CHECK FAILED: $*" >&2
    exit 1
}

ts() { gdbus call --session --dest "$TS_DEST" --object-path "$TS_OBJ" --method "$TS_IFACE.$1" "${@:2}"; }

# Each answered owner call is counted so the timing lines can be matched one per call.
paste_call() {
    local out
    out="$(gjs -m "$CLIENT_JS" paste "$@" 2>&1 || true)"
    if [[ "$out" == *result=* ]]; then echo x >> "$TEST_DIR/paste.calls"; fi
    printf '%s' "$out"
}
terminal_call() {
    local out
    out="$(gjs -m "$CLIENT_JS" terminal "$@" 2>&1 || true)"
    if [[ "$out" == *terminal=* ]]; then echo x >> "$TEST_DIR/terminal.calls"; fi
    printf '%s' "$out"
}
slide_call() {
    local out
    out="$(gjs -m "$CLIENT_JS" slide "$@" 2>&1 || true)"
    printf '%s' "$out"
}

ts_str() {
    local out
    out="$(ts "$@")"
    out="${out#(}"
    out="${out%)}"
    out="${out%,}"
    out="${out#uint32 }"
    out="${out#\'}"
    out="${out%\'}"
    printf '%s' "$out"
}

# 46 and 48 paint a mapped window only while something on the stage moves, and the first-frame evidence
# below waits for one (TASK-4.3.3); 50 paints on its own.
if [[ "$SHELL_MAJOR" -lt 50 ]]; then
    ts StartFrameProbe >/dev/null
fi

LAYOUT=""
read_layout() { LAYOUT="$(ts_str Layout)"; }
# Fields are joined with ' ; ' by the test source: trim both ends, then strip the key.
field() { printf '%s' "$LAYOUT" | tr ';' '\n' | sed -e 's/^ *//' -e 's/ *$//' | sed -n "s/^$1//p" | head -n1; }
case_field() { printf '%s' "$CASE_LAYOUT" | tr ';' '\n' | sed -e 's/^ *//' -e 's/ *$//' | sed -n "s/^$1//p" | head -n1; }

count_signals() { grep -c "\"signal\":\"$1\"" "$SIGNALS" 2>/dev/null || true; }
last_signal() { grep "\"signal\":\"$1\"" "$SIGNALS" | tail -n1; }

wait_for_window() {
    for _ in $(seq 1 100); do
        read_layout
        printf '%s' "$LAYOUT" | grep -q "window=$1|" && return 0
        sleep 0.1
    done
    fail "window $1 did not appear"
}

wait_for_no_window() {
    for _ in $(seq 1 100); do
        read_layout
        printf '%s' "$LAYOUT" | grep -q "window=$1|" || return 0
        sleep 0.1
    done
    fail "window $1 did not disappear"
}

wait_for_focus() {
    for _ in $(seq 1 100); do
        read_layout
        [[ "$(field 'focus=' | cut -d'|' -f3)" == "$1" ]] && return 0
        sleep 0.1
    done
    fail "focus did not reach $1 (focus=$(field 'focus='))"
}

# GTK windows read 0x0 until their first commit lands; centres and moves need the real size.
wait_for_window_sized() {
    for _ in $(seq 1 100); do
        read_layout
        local rect w h
        rect="$(window_rect "$1")"
        IFS=, read -r _x _y w h <<<"$rect"
        [[ -n "$rect" && "$w" -gt 0 && "$h" -gt 0 ]] && return 0
        sleep 0.1
    done
    fail "window $1 never got a size"
}

window_rect() { field "window=$1|" | cut -d'|' -f1 | tr 'x' ','; }

center_of() {
    local x y w h
    IFS=, read -r x y w h <<<"$1"
    echo "$((x + w / 2)),$((y + h / 2))"
}

# The work-area JSON of the monitor containing a point, for relativeAnchor expectations.
work_area_json_for_point() {
    local x="${1%,*}" y="${1#*,}" i=0 mon work wx wy ww wh
    while mon="$(field "monitor=$i:")" && [[ -n "$mon" ]]; do
        local mx my mw mh scale
        IFS=, read -r mx my mw mh scale <<<"$mon"
        if ((x >= mx && x < mx + mw && y >= my && y < my + mh)); then
            work="$(field "work=$i:")"
            IFS=, read -r wx wy ww wh <<<"$work"
            printf '{"x":%s,"y":%s,"width":%s,"height":%s}' "$wx" "$wy" "$ww" "$wh"
            return 0
        fi
        i=$((i + 1))
    done
    printf '{"x":0,"y":0,"width":1920,"height":1080}'
}

# Builds the computePopupPosition input from the layout captured in $CASE_LAYOUT.
build_position_json() {
    # $1 mode, $2 anchorX, $3 anchorY, $4 screen, $5 relX, $6 relY, $7 target x,y,w,h|none,
    # $8 frameWidth, $9 frameHeight
    local monitors="" workareas="" i=0 mon work
    while mon="$(case_field "monitor=$i:")" && [[ -n "$mon" ]]; do
        local mx my mw mh scale
        IFS=, read -r mx my mw mh scale <<<"$mon"
        monitors+="${monitors:+,}{\"x\":$mx,\"y\":$my,\"width\":$mw,\"height\":$mh}"
        work="$(case_field "work=$i:")"
        local wx wy ww wh
        IFS=, read -r wx wy ww wh <<<"$work"
        workareas+="${workareas:+,}{\"x\":$wx,\"y\":$wy,\"width\":$ww,\"height\":$wh}"
        i=$((i + 1))
    done
    [[ "$i" -gt 0 ]] || fail "layout has no monitors: $CASE_LAYOUT"
    local ptr px py pm
    ptr="$(case_field 'pointer=')"
    IFS=, read -r px py <<<"$ptr"
    pm="$(case_field 'pointer_monitor=')"
    local tf="null"
    if [[ "$7" != none ]]; then
        local tx ty tw th
        IFS=, read -r tx ty tw th <<<"$7"
        tf="{\"x\":$tx,\"y\":$ty,\"width\":$tw,\"height\":$th}"
    fi
    printf '{"mode":"%s","anchorX":%s,"anchorY":%s,"screen":%s,"relX":%s,"relY":%s,"pointer":[%s,%s],"pointerMonitor":%s,"monitors":[%s],"workAreas":[%s],"targetFrame":%s,"frameWidth":%s,"frameHeight":%s}' \
        "$1" "${2:-0}" "${3:-0}" "${4:-0}" "${5:-0.5}" "${6:-0.8}" "$px" "$py" "$pm" "$monitors" "$workareas" "$tf" "$8" "$9"
}

# Runs one PresentPopup case and asserts result, zero jump and (when asked) the exact position.
# $1 label, $2 expected result, $3 expected x,y|none, $4 mode, $5 anchorX, $6 anchorY, $7 screen,
# $8 relX, $9 relY, ${10} target x,y,w,h|none, ${11..} extra client args
run_present_case() {
    local label="$1" expect_result="$2" expect_xy="$3"
    local mode="$4" anchor_x="$5" anchor_y="$6" screen="$7" rel_x="$8" rel_y="$9" target="${10}"
    shift 10
    local extras=("${@}")
    CASE_LAYOUT="$(ts_str Layout)"
    ts ArmPopupObserver >/dev/null
    local out="$TEST_DIR/present-$label.out"
    gjs -m "$CLIENT_JS" present "$mode" "anchor_x=$anchor_x" "anchor_y=$anchor_y" \
        "screen=$screen" "rel_x=$rel_x" "rel_y=$rel_y" "${extras[@]}" --stay-ms=8000 > "$out" 2>&1 &
    LAST_CLIENT_PID=$!
    local result=""
    for _ in $(seq 1 100); do
        result="$(grep -oP '^result=\K.*' "$out" || true)"
        [[ -n "$result" ]] && break
        sleep 0.1
    done
    [[ -n "$result" ]] || fail "$label: no PresentPopup result within 10 s ($(cat "$out"))"
    [[ "$result" == "$expect_result" ]] || fail "$label: result=$result, expected $expect_result"

    local report=""
    for _ in $(seq 1 50); do
        report="$(ts_str PopupObserverReport)"
        [[ "$report" == first_frame=* ]] && break
        sleep 0.1
    done
    [[ "$report" == first_frame=* ]] || fail "$label: observer saw no first frame ($report)"
    sleep 0.3
    local later_report
    later_report="$(ts_str PopupObserverReport)"
    local first_frame later
    first_frame="$(sed -n 's/.*first_frame=\([^ ]*\).*/\1/p' <<<"$report")"
    later="$(sed -n 's/.*later=\([^ ]*\).*/\1/p' <<<"$later_report")"
    local identity
    identity="$(sed -n 's/.*identity=\(.*\)/\1/p' <<<"$report")"
    [[ -n "$first_frame" && "$first_frame" != none ]] || fail "$label: no first-frame rect"
    # GNOME 46's integer scaling (no scale-monitor-framebuffer) shows the first frame at the buffer's size
    # times the monitor scale until the client learns it, and the shell clamps that frame, so only the
    # size relation holds (C-068).
    if [[ "${FIRST_FRAME_SIZE_FACTOR:-1}" != 1 ]]; then
        [[ "$first_frame" =~ ,([0-9]+)x([0-9]+)$ ]]
        local first_w="${BASH_REMATCH[1]}" first_h="${BASH_REMATCH[2]}"
        [[ "$later" =~ ,([0-9]+)x([0-9]+)$ ]]
        (( first_w == BASH_REMATCH[1] * FIRST_FRAME_SIZE_FACTOR && first_h == BASH_REMATCH[2] * FIRST_FRAME_SIZE_FACTOR )) ||
            fail "$label: the first frame is not $FIRST_FRAME_SIZE_FACTOR times the later size (first_frame=$first_frame later=$later)"
    else
        [[ "$first_frame" == "$later" ]] || fail "$label: zero jump broken (first_frame=$first_frame later=$later)"
    fi
    # TASK-2.2.1-R5: the popup is no dock or Alt+Tab entry.
    # Before 50 the shell has no way to hide a window the extension did not spawn: it stays listed (C-067).
    if [[ "$SHELL_MAJOR" -ge 50 ]]; then
        [[ "$later_report" == *"skip_taskbar=true"* ]] || fail "$label: popup is in the window list ($later_report)"
    else
        [[ "$later_report" == *"skip_taskbar=false"* ]] || fail "$label: popup left the window list on GNOME $SHELL_MAJOR ($later_report)"
    fi
    # TASK-2.2.1-R6: the tracker lists the window at creation (a RUNNING then a STOPPED event); both
    # must land before the window maps, or the dash draws an entry for a frame and removes it.
    [[ "$later_report" == *"app_states="* && "$later_report" != *"shown=1"* ]] ||
        fail "$label: the popup left the shell's app list only after it mapped ($later_report)"
    echo "    $label: result=$result first_frame=$first_frame later=$later identity=$identity"

    # C-067b: from the panel button the popup fades in while dropping from under the top bar;
    # every other opening keeps the shell's own map effect. Either way it ends at rest.
    local first_xform settled_xform
    first_xform="$(sed -n 's/.*first_xform=\([^ ]*\).*/\1/p' <<<"$report")"
    settled_xform="$(sed -n 's/.*settled_xform=\([^ ]*\).*/\1/p' <<<"$later_report")"
    local f_op f_sx f_sy f_ty f_pv
    IFS=, read -r f_op f_sx f_sy f_ty f_pv <<<"$first_xform"
    if [[ "$mode" == panel-icon && "$SHELL_MAJOR" -ge 50 ]]; then
        (( f_op < 128 && f_ty < 0 )) || fail "$label: the first frame is not the start of a slide-in ($first_xform)"
        [[ "$f_sx" == 1.00 && "$f_sy" == 1.00 ]] || fail "$label: the slide-in scales the window ($first_xform)"
    elif [[ "$mode" == panel-icon ]]; then
        # 46 and 48 map the window before the request arrives: the stock effect, never a slide begun late (C-080).
        (( f_ty == 0 )) || fail "$label: a slide began on GNOME $SHELL_MAJOR ($first_xform)"
    else
        (( f_ty == 0 )) || fail "$label: only a panel opening slides ($first_xform)"
    fi
    [[ "$settled_xform" == 255,1.00,1.00,0,* ]] || fail "$label: the popup did not end at rest ($settled_xform)"
    echo "    $label: first frame $first_xform, settled $settled_xform"

    if [[ "$expect_xy" != none ]]; then
        local w h
        IFS=, read -r _x _y w h < <(tr 'x' ',' <<<"$first_frame" | cut -d, -f1,2,3,4)
        local json expected
        json="$(build_position_json "$mode" "$anchor_x" "$anchor_y" "$screen" "$rel_x" "$rel_y" "$target" "$w" "$h")"
        expected="$(gjs -m "$EXPECTED_JS" "$json")"
        local fx fy f_rest ex ey e_rest
        IFS=, read -r fx fy f_rest <<<"$first_frame"
        IFS=, read -r ex ey e_rest <<<"$expected"
        if [[ "$expect_xy" != any ]]; then
            IFS=, read -r ex ey e_rest <<<"$expect_xy"
        fi
        if [[ $((fx - ex)) -gt 1 || $((ex - fx)) -gt 1 || $((fy - ey)) -gt 1 || $((ey - fy)) -gt 1 ]]; then
            fail "$label: placed at $fx,$fy but placement.js predicts $ex,$ey"
        fi
        echo "    $label: placed $fx,$fy == placement.js $ex,$ey"
    fi
}

# C-075: the popup the client hides rises back under the panel when the panel opened it; every
# other opening keeps the shell's own close effect (it shrinks about the centre).
check_close() {
    local label="$1" report="" xform op sx sy ty pv
    for _ in $(seq 1 40); do
        report="$(ts_str PopupObserverReport)"
        [[ "$report" == close=* && "$report" != *close_xform=none* ]] && break
        sleep 0.1
    done
    [[ "$report" == close=unmanaged* ]] || fail "$label: the hidden popup was not closed through the shell ($report)"
    xform="$(sed -n 's/.*close_xform=\([^ ]*\).*/\1/p' <<<"$report")"
    IFS=, read -r op sx sy ty pv <<<"$xform"
    if [[ "$label" == panel-icon && "$SHELL_MAJOR" -ge 50 ]]; then
        (( ty <= -8 )) && [[ "$sx" == 1.00 && "$sy" == 1.00 ]] ||
            fail "$label: the close does not rise back under the panel ($xform)"
    else
        (( ty == 0 )) || fail "$label: only a panel opening rises on close ($xform)"
    fi
    echo "    $label: closing $xform"
}

kill_client() {
    if kill -0 "$LAST_CLIENT_PID" 2>/dev/null; then
        kill -TERM "$LAST_CLIENT_PID" 2>/dev/null || true
        wait "$LAST_CLIENT_PID" 2>/dev/null || true
    fi
}

SIGNALS="$TEST_DIR/signals.jsonl"
gjs -m "$CLIENT_JS" monitor --stay-ms=0 > "$SIGNALS" 2>&1 &
MONITOR_PID=$!
# With no owner of the app name the extension starts the app instead of emitting (TASK-4.2.2).
gjs -m "$CLIENT_JS" hold-name --stay-ms=0 > "$TEST_DIR/hold-name.log" 2>&1 &
HOLDER_PID=$!
sleep 0.5

echo '  Criterion 5a: the shortcut is bound in Shell.ActionMode.NORMAL'
mode="$(ts_str ShortcutActionMode)"
[[ "$mode" == "1" ]] || fail "ShortcutActionMode=$mode, expected 1 (NORMAL)"
echo '  Criterion 5a: OK'

echo '  Criterion 5b: token minting, pointer and identity; a second window gets token + 1'
gjs -m "$CLIENT_JS" window focus-one --app-id=io.github.smlblr.CoppyTestOne --stay-ms=0 > "$TEST_DIR/focus-one.out" 2>&1 &
FOCUS_ONE_PID=$!
gjs -m "$CLIENT_JS" window focus-two --app-id=io.github.smlblr.CoppyTestTwo --stay-ms=0 > "$TEST_DIR/focus-two.out" 2>&1 &
FOCUS_TWO_PID=$!
wait_for_window focus-one
wait_for_window focus-two
wait_for_window_sized focus-one
wait_for_window_sized focus-two
ts MoveWindow focus-one 100 100 >/dev/null
ts MoveWindow focus-two 1100 100 >/dev/null
sleep 0.4

before="$(count_signals ShortcutActivated)"
# The immediate readback after a virtual move is stale (MEMORY trap): settle, then read Layout.
ts WarpPointer "$(center_of "$(window_rect focus-one)" | cut -d, -f1)" "$(center_of "$(window_rect focus-one)" | cut -d, -f2)" >/dev/null
sleep 0.3
read_layout
warp="$(field 'pointer=')"
ts FocusWindow focus-one >/dev/null
wait_for_focus focus-one
ts TriggerShortcut >/dev/null
sleep 0.3
after="$(count_signals ShortcutActivated)"
[[ $((after - before)) -eq 1 ]] || fail "5b: expected exactly one ShortcutActivated, got $((after - before))"
line="$(last_signal ShortcutActivated)"
token1="$(jq -r .token <<<"$line")"
[[ "$token1" -gt 0 ]] || fail "5b: token $token1 is not non-zero"
[[ "$(jq -r .pointerX <<<"$line"),$(jq -r .pointerY <<<"$line")" == "$warp" ]] || \
    fail "5b: pointer $(jq -r '.pointerX,.pointerY' <<<"$line") != warped $warp"
read_layout
focus_line="$(field 'focus=')"
[[ "${focus_line##*|}" == "focus-one" ]] || fail "5b: focus is not focus-one ($focus_line)"
[[ "$(jq -r .appId <<<"$line")" == "io.github.smlblr.CoppyTestOne" ]] || fail "5b: appId mismatch ($line)"
wm_expected="$(cut -d'|' -f2 <<<"$focus_line")"
[[ "$(jq -r .wmClass <<<"$line")" == "$wm_expected" ]] || fail "5b: wmClass mismatch ($line)"

warp2_target="$(center_of "$(window_rect focus-two)")"
ts WarpPointer "${warp2_target%,*}" "${warp2_target#*,}" >/dev/null
sleep 0.3
read_layout
warp2="$(field 'pointer=')"
ts FocusWindow focus-two >/dev/null
wait_for_focus focus-two
ts TriggerShortcut >/dev/null
sleep 0.3
line2="$(last_signal ShortcutActivated)"
token2="$(jq -r .token <<<"$line2")"
[[ "$token2" -eq $((token1 + 1)) ]] || fail "5b: second token $token2 != $((token1 + 1))"
[[ "$(jq -r .pointerX <<<"$line2"),$(jq -r .pointerY <<<"$line2")" == "$warp2" ]] || \
    fail "5b: second pointer mismatch ($line2)"
app2="$(jq -r .appId <<<"$line2")"
wm2="$(jq -r .wmClass <<<"$line2")"
# Each window carries its own identity: a stale identity riding a fresh token would fail here.
[[ "$app2" == "io.github.smlblr.CoppyTestTwo" ]] || fail "5b: second appId $app2"
[[ -n "$wm2" && "$wm2" != "$(jq -r .wmClass <<<"$line")" ]] || fail "5b: second wmClass $wm2"
echo '  Criterion 5b: OK'

echo '  Criterion 5d: with no focused window the signal carries token 0'
kill "$FOCUS_ONE_PID" "$FOCUS_TWO_PID" 2>/dev/null || true
wait "$FOCUS_ONE_PID" "$FOCUS_TWO_PID" 2>/dev/null || true
wait_for_no_window focus-one
wait_for_no_window focus-two
for _ in $(seq 1 50); do
    read_layout
    [[ "$(field 'focus=')" == "none" ]] && break
    sleep 0.1
done
[[ "$(field 'focus=')" == "none" ]] || fail "5d: a window still has focus ($(field 'focus='))"
ts TriggerShortcut >/dev/null
sleep 0.3
line3="$(last_signal ShortcutActivated)"
[[ "$(jq -r .token <<<"$line3")" == "0" ]] || fail "5d: expected token 0, got $line3"
echo '  Criterion 5d: OK'

echo '  Criterion 5e: placement per mode'
ts WarpPointer 400 300 >/dev/null
run_present_case cursor ok any cursor 0 0 0 0.5 0.8 none --hide-after=2500
check_close cursor
kill_client
wait_for_no_window coppy-popup
run_present_case panel-icon ok any panel-icon 500 400 0 0.5 0.8 none --hide-after=2500
check_close panel-icon
kill_client
wait_for_no_window coppy-popup
run_present_case center ok any center 0 0 1 0.5 0.8 none
kill_client
wait_for_no_window coppy-popup
run_present_case last-position ok any last-position 0 0 1 0.25 0.3 none
kill_client
wait_for_no_window coppy-popup
gjs -m "$CLIENT_JS" window focus-three --stay-ms=0 > "$TEST_DIR/focus-three.out" 2>&1 &
FOCUS_THREE_PID=$!
wait_for_window focus-three
wait_for_window_sized focus-three
ts WarpPointer "$(center_of "$(window_rect focus-three)" | cut -d, -f1)" "$(center_of "$(window_rect focus-three)" | cut -d, -f2)" >/dev/null
ts FocusWindow focus-three >/dev/null
wait_for_focus focus-three
ts TriggerShortcut >/dev/null
sleep 0.3
line3b="$(last_signal ShortcutActivated)"
token3="$(jq -r .token <<<"$line3b")"
app3="$(jq -r .appId <<<"$line3b")"
wm3="$(jq -r .wmClass <<<"$line3b")"
run_present_case window ok any window 0 0 0 0.5 0.8 "$(window_rect focus-three)"
kill_client
wait_for_no_window coppy-popup
run_present_case center-screen2 ok any center 0 0 2 0.5 0.8 none
echo '  Criterion 5e: OK (five modes plus screen=2 on the second monitor)'

echo '  Criterion 5c: with the popup focused a trigger re-emits the previous token'
trigger_before="$(count_signals ShortcutActivated)"
ts TriggerShortcut >/dev/null
sleep 0.3
trigger_after="$(count_signals ShortcutActivated)"
[[ $((trigger_after - trigger_before)) -eq 1 ]] || fail "5c: expected one ShortcutActivated"
line4="$(last_signal ShortcutActivated)"
[[ "$(jq -r .token <<<"$line4")" == "$token3" ]] || fail "5c: token $(jq -r .token <<<"$line4") != stored $token3"
[[ "$(jq -r .appId <<<"$line4")" == "$app3" && "$(jq -r .wmClass <<<"$line4")" == "$wm3" ]] || \
    fail "5c: identity $(jq -r '.appId,.wmClass' <<<"$line4") != stored $app3/$wm3"
echo '  Criterion 5c: OK'

echo '  Criterion 5h: a scripted drag ends with exactly one PopupMoved matching relativeAnchor'
moved_before="$(count_signals PopupMoved)"
ts_str DragPopup 200 100 >/dev/null
sleep 0.5
moved_after="$(count_signals PopupMoved)"
[[ $((moved_after - moved_before)) -eq 1 ]] || fail "5h: expected exactly one PopupMoved, got $((moved_after - moved_before))"
read_layout
popup_rect="$(window_rect coppy-popup)"
popup_line="$(last_signal PopupMoved)"
# The anchor expectation is computed here, not with placement.js: comparing the extension with
# the same module would be tautological (a swapped axis would agree with itself).
IFS=, read -r fx fy fw fh <<<"$popup_rect"
wa_json="$(work_area_json_for_point "$(center_of "$popup_rect")")"
wx="$(jq -r .x <<<"$wa_json")"
wy="$(jq -r .y <<<"$wa_json")"
ww="$(jq -r .width <<<"$wa_json")"
wh="$(jq -r .height <<<"$wa_json")"
anchor_got_x="$(jq -r .relX <<<"$popup_line")"
anchor_got_y="$(jq -r .relY <<<"$popup_line")"
verdict="$(awk -v fx="$fx" -v fy="$fy" -v fw="$fw" -v wx="$wx" -v wy="$wy" -v ww="$ww" -v wh="$wh" \
    -v gx="$anchor_got_x" -v gy="$anchor_got_y" 'BEGIN {
        ex = (fx + fw / 2 - wx) / ww;
        ey = (fy - wy) / wh;
        if (ex < 0) ex = 0; if (ex > 1) ex = 1;
        if (ey < 0) ey = 0; if (ey > 1) ey = 1;
        dx = gx - ex; dy = gy - ey; if (dx < 0) dx = -dx; if (dy < 0) dy = -dy;
        printf "%s expected=%.6f,%.6f", (dx <= 0.02 && dy <= 0.02) ? "ok" : "bad", ex, ey;
    }')"
[[ "$verdict" == ok* ]] || fail "5h: anchor $anchor_got_x,$anchor_got_y != $verdict"
echo "  Criterion 5h: OK (rel_x=$anchor_got_x rel_y=$anchor_got_y $verdict)"
kill_client
wait_for_no_window coppy-popup

echo '  Criterion 5e (continues): a closed target window no longer resolves'
kill "$FOCUS_THREE_PID" 2>/dev/null || true
wait "$FOCUS_THREE_PID" 2>/dev/null || true
wait_for_no_window focus-three
run_present_case window-no-target ok any window 0 0 0 0.5 0.8 none
kill_client
wait_for_no_window coppy-popup

echo '  Criterion 5e (continues): a second present while the popup is mapped places it at once'
again_out="$(gjs -m "$CLIENT_JS" present cursor --again --stay-ms=300 2>&1 || true)"
[[ "$again_out" == *"result=ok"* && "$again_out" == *"result2=ok"* ]] || fail "5e: re-present answered '$again_out'"
wait_for_no_window coppy-popup
echo '  Criterion 5e (continues): OK'

echo '  Criterion 5f: no window within 1000 ms answers "no-window"'
out="$TEST_DIR/present-nowindow.out"
gjs -m "$CLIENT_JS" present cursor --no-window --stay-ms=100 > "$out" 2>&1 &
NOPOPUP_PID=$!
result=""
for _ in $(seq 1 80); do
    result="$(grep -oP '^result=\K.*' "$out" || true)"
    [[ -n "$result" ]] && break
    sleep 0.1
done
wait "$NOPOPUP_PID" 2>/dev/null || true
[[ "$result" == "no-window" ]] || fail "5f: result=$result, expected no-window"
echo '  Criterion 5f: OK'

echo '  Criterion 5g: foreign caller and invalid arguments are refused by name'
foreign_out="$(gjs -m "$CLIENT_JS" present --foreign cursor --no-window --stay-ms=100 2>&1 || true)"
[[ "$foreign_out" == *"io.github.smlblr.Coppy.Error.AccessDenied"* ]] || \
    fail "5g: foreign caller got: $foreign_out"
invalid_mode_out="$(gjs -m "$CLIENT_JS" present nowhere --no-window --stay-ms=100 2>&1 || true)"
[[ "$invalid_mode_out" == *"io.github.smlblr.Coppy.Error.InvalidArgument"* ]] || \
    fail "5g: bad mode got: $invalid_mode_out"
invalid_rel_out="$(gjs -m "$CLIENT_JS" present rel_x=2.0 --no-window --stay-ms=100 2>&1 || true)"
[[ "$invalid_rel_out" == *"io.github.smlblr.Coppy.Error.InvalidArgument"* ]] || \
    fail "5g: bad rel_x got: $invalid_rel_out"
echo '  Criterion 5g: OK'

echo '  Criteria 4a/4b: focus returns to the token window and a combo is sent'
gjs -m "$CLIENT_JS" window focus-paste --stay-ms=0 > "$TEST_DIR/focus-paste.out" 2>&1 &
FOCUS_PASTE_PID=$!
wait_for_window focus-paste
wait_for_window_sized focus-paste
ts FocusWindow focus-paste >/dev/null
wait_for_focus focus-paste
ts TriggerShortcut >/dev/null
sleep 0.3
line5="$(last_signal ShortcutActivated)"
tokenP="$(jq -r .token <<<"$line5")"
[[ "$tokenP" -gt 0 ]] || fail "4a: no live token minted ($line5)"
# The popup takes focus, so the paste call is the only thing that can bring the target back.
gjs -m "$CLIENT_JS" present cursor --stay-ms=0 > "$TEST_DIR/popup-for-paste.out" 2>&1 &
PASTE_POPUP_PID=$!
for _ in $(seq 1 100); do
    grep -q '^result=ok' "$TEST_DIR/popup-for-paste.out" 2>/dev/null && break
    sleep 0.1
done
read_layout
[[ "$(field 'focus=' | cut -d'|' -f3)" == "coppy-popup" ]] || fail "4a: the popup did not take focus"

paste_out="$(paste_call "$tokenP" none --stay-ms=100 2>&1 || true)"
[[ "$paste_out" == *"result=focused"* ]] || fail "4a: none answered '$paste_out'"
wait_for_focus focus-paste

ts FocusWindow coppy-popup >/dev/null
wait_for_focus coppy-popup
paste_out="$(paste_call "$tokenP" shift-insert --stay-ms=100 2>&1 || true)"
[[ "$paste_out" == *"result=pasted"* ]] || fail "4b: shift-insert answered '$paste_out'"
wait_for_focus focus-paste
if [[ "${COPPY_DEBUG_TIMING:-}" == "1" ]]; then
    # Keys are invisible headless; the shell logs whom focus was on when it sent them.
    [[ "$(grep 'coppy: paste focus=' "$COPPY_SHELL_LOG" | tail -n1)" == *"focus=target" ]] || \
        fail "4b: the combo was sent while focus was not on the target"
fi
echo '  Criteria 4a/4b: OK (focused and pasted; focus asserted from the shell side)'

echo '  Criterion 4c: token 0 answers no-target without touching focus'
paste_out="$(paste_call 0 shift-insert --stay-ms=100 2>&1 || true)"
[[ "$paste_out" == *"result=no-target"* ]] || fail "4c: token 0 answered '$paste_out'"
read_layout
[[ "$(field 'focus=' | cut -d'|' -f3)" == "focus-paste" ]] || fail "4c: focus changed ($(field 'focus='))"
echo '  Criterion 4c: OK'

echo '  Criterion 4e: an older token resolves to nothing once a newer one is minted'
ts FocusWindow focus-paste >/dev/null
wait_for_focus focus-paste
ts TriggerShortcut >/dev/null
sleep 0.3
line6="$(last_signal ShortcutActivated)"
tokenP2="$(jq -r .token <<<"$line6")"
[[ "$tokenP2" -eq $((tokenP + 1)) ]] || fail "4e: second token $tokenP2 != $((tokenP + 1))"
paste_out="$(paste_call "$tokenP" shift-insert --stay-ms=100 2>&1 || true)"
[[ "$paste_out" == *"result=no-target"* ]] || fail "4e: older token answered '$paste_out'"
echo '  Criterion 4e: OK'

echo '  Criterion 4d: a closed target window answers no-target and leaves focus alone'
kill "$FOCUS_PASTE_PID" 2>/dev/null || true
wait "$FOCUS_PASTE_PID" 2>/dev/null || true
wait_for_no_window focus-paste
read_layout
focus_before="$(field 'focus=')"
paste_out="$(paste_call "$tokenP2" shift-insert --stay-ms=100 2>&1 || true)"
[[ "$paste_out" == *"result=no-target"* ]] || fail "4d: closed target answered '$paste_out'"
read_layout
[[ "$(field 'focus=')" == "$focus_before" ]] || fail "4d: focus changed ($focus_before -> $(field 'focus='))"
echo '  Criterion 4d: OK'

echo '  Criteria 4f/4g: refusals by name — bad combo, foreign caller on both methods'
paste_out="$(paste_call 0 ctrl+v --stay-ms=100 2>&1 || true)"
[[ "$paste_out" == *"io.github.smlblr.Coppy.Error.InvalidArgument"* ]] || fail "4f: ctrl+v answered '$paste_out'"
paste_out="$(paste_call --foreign 1 shift-insert --stay-ms=100 2>&1 || true)"
[[ "$paste_out" == *"io.github.smlblr.Coppy.Error.AccessDenied"* ]] || fail "4g: foreign paste answered '$paste_out'"
terminal_out="$(terminal_call --foreign 1 --stay-ms=100 2>&1 || true)"
[[ "$terminal_out" == *"io.github.smlblr.Coppy.Error.AccessDenied"* ]] || fail "4g: foreign terminal answered '$terminal_out'"
echo '  Criteria 4f/4g: OK'

echo '  Criterion 4h: TargetIsTerminal is false headless and for token 0'
gjs -m "$CLIENT_JS" window focus-term --stay-ms=0 > "$TEST_DIR/focus-term.out" 2>&1 &
FOCUS_TERM_PID=$!
wait_for_window focus-term
wait_for_window_sized focus-term
ts FocusWindow focus-term >/dev/null
wait_for_focus focus-term
ts TriggerShortcut >/dev/null
sleep 0.3
line7="$(last_signal ShortcutActivated)"
tokenT="$(jq -r .token <<<"$line7")"
[[ "$tokenT" -gt 0 ]] || fail "4h: no token for the terminal case"
terminal_out="$(terminal_call "$tokenT" --stay-ms=100 2>&1 || true)"
[[ "$terminal_out" == *"terminal=false"* ]] || fail "4h: live token answered '$terminal_out'"
terminal_out="$(terminal_call 0 --stay-ms=100 2>&1 || true)"
[[ "$terminal_out" == *"terminal=false"* ]] || fail "4h: token 0 answered '$terminal_out'"
# C-019: the shell maps Clutter TERMINAL (12) to IBus TERMINAL (10); only the IBus compare is true.
ts SimulateInputPurpose 12 true >/dev/null
terminal_out="$(terminal_call "$tokenT" --stay-ms=100 2>&1 || true)"
[[ "$terminal_out" == *"terminal=true"* ]] || fail "4h: a terminal purpose answered '$terminal_out'"
ts SimulateInputPurpose 12 false >/dev/null
terminal_out="$(terminal_call "$tokenT" --stay-ms=100 2>&1 || true)"
[[ "$terminal_out" == *"terminal=false"* ]] || fail "4h: stale purpose without focus answered '$terminal_out'"
ts SimulateInputPurpose 0 true >/dev/null
terminal_out="$(terminal_call "$tokenT" --stay-ms=100 2>&1 || true)"
[[ "$terminal_out" == *"terminal=false"* ]] || fail "4h: a normal purpose answered '$terminal_out'"
ts SimulateInputPurpose 0 false >/dev/null
echo '  Criterion 4h: OK'

kill "$FOCUS_TERM_PID" "$PASTE_POPUP_PID" 2>/dev/null || true
wait "$FOCUS_TERM_PID" "$PASTE_POPUP_PID" 2>/dev/null || true
wait_for_no_window focus-term
wait_for_no_window coppy-popup

if [[ "$SHELL_MAJOR" -lt 48 ]]; then
    echo '  Criterion 6: zero jump at scale 2x, GNOME 46 integer scaling: the first frame is twice the size (C-068)'
    gjs -m "$SCALE_JS" 1 2 >/dev/null
    sleep 0.7
    read_layout
    [[ "$(field 'monitor=1:')" == *"scale=2"* ]] || fail "6: monitor 1 did not take scale 2 ($(field 'monitor=1:'))"
    legacy_center="$(center_of "$(cut -d, -f1-4 <<<"$(field 'monitor=1:')")")"
    ts WarpPointer "${legacy_center%,*}" "${legacy_center#*,}" >/dev/null
    FIRST_FRAME_SIZE_FACTOR=2 run_present_case scale2-legacy-ok ok any cursor 0 0 0 0.5 0.8 none
    kill_client
    wait_for_no_window coppy-popup
    # What 24.04 offers as fractional scaling, and what 48 and 50 do by default (C-068).
    gjs -m "$SCALE_JS" 1 1 >/dev/null
    gsettings set org.gnome.mutter experimental-features "['scale-monitor-framebuffer']"
    sleep 0.7
fi
echo '  Criterion 6: zero jump at scale 2x'
gjs -m "$SCALE_JS" 1 2 >/dev/null
sleep 0.7
read_layout
scaled="$(field 'monitor=1:')"
[[ "$scaled" == *"scale=2"* ]] || fail "6: monitor 1 did not take scale 2 ($scaled)"
scale2_rect="$(cut -d, -f1-4 <<<"$scaled")"
scale2_center="$(center_of "$scale2_rect")"
ts WarpPointer "${scale2_center%,*}" "${scale2_center#*,}" >/dev/null
run_present_case scale2-ok ok any cursor 0 0 0 0.5 0.8 none
echo "  Criterion 6: scale=2 result=ok first_frame/later equal, monitor1=$scale2_rect"
kill_client
wait_for_no_window coppy-popup

echo '  Criterion 6: zero jump at scale 1.25x'
gjs -m "$SCALE_JS" 1 1.25 >/dev/null
sleep 0.7
read_layout
scaled="$(field 'monitor=1:')"
[[ "$scaled" == *"scale=1.25"* ]] || fail "6: monitor 1 did not take scale 1.25 ($scaled)"
scale125_rect="$(cut -d, -f1-4 <<<"$scaled")"
scale125_center="$(center_of "$scale125_rect")"
ts WarpPointer "${scale125_center%,*}" "${scale125_center#*,}" >/dev/null
run_present_case scale125-ok ok any cursor 0 0 0 0.5 0.8 none
echo "  Criterion 6: scale=1.25 result=ok first_frame/later equal, monitor1=$scale125_rect"
kill_client
wait_for_no_window coppy-popup

echo '=== Criterion 7: SlidePopup (TASK-2.3.4) ==='
echo '  SlidePopup: foreign caller refused'
slide_foreign="$(slide_call --foreign 411 2>&1 || true)"
[[ "$slide_foreign" == *"io.github.smlblr.Coppy.Error.AccessDenied"* ]] || fail "SlidePopup foreign caller was not rejected: $slide_foreign"

echo '  SlidePopup: no popup returns no-window'
slide_nowin="$(slide_call 411 2>&1 || true)"
[[ "$slide_nowin" == *"result=no-window"* ]] || fail "SlidePopup without popup: $slide_nowin"

echo '  SlidePopup: invalid extra_width (0) returns InvalidArgument'
slide_zero="$(slide_call 0 2>&1 || true)"
[[ "$slide_zero" == *"io.github.smlblr.Coppy.Error.InvalidArgument"* ]] || fail "SlidePopup 0: $slide_zero"

echo '  SlidePopup: right edge moves left with x - extra_width and width + extra_width, then restores'
gjs -m "$CLIENT_JS" present panel-icon anchor_x=1800 anchor_y=300 screen=0 \
    --slide-steps=411,-411 --slide-delay=1500 --stay-ms=500 > "$TEST_DIR/slide-popup-right.out" 2>&1 &
SLIDE_POPUP_PID=$!
wait_for_window coppy-popup
wait_for_window_sized coppy-popup
read_layout
rect_before="$(window_rect coppy-popup)"
IFS=, read -r bx by bw bh <<<"$rect_before"

for _ in $(seq 1 100); do
    grep -q '^slide_step=411 ' "$TEST_DIR/slide-popup-right.out" 2>/dev/null && break
    sleep 0.05
done
res1="$(grep '^slide_step=411 ' "$TEST_DIR/slide-popup-right.out" | head -n1)"
[[ "$res1" == *"result=left"* ]] || fail "SlidePopup right edge expected left, got $res1"
echo x >> "$TEST_DIR/slide.calls"
read_layout
rect_after="$(window_rect coppy-popup)"
IFS=, read -r ax ay aw ah <<<"$rect_after"
[[ "$ax" -eq $((bx - 411)) ]] || fail "SlidePopup left: ax=$ax != $((bx - 411))"
[[ "$aw" -eq $((bw + 411)) ]] || fail "SlidePopup left: aw=$aw != $((bw + 411))"

echo '  SlidePopup: narrowing restore restores original rect'
for _ in $(seq 1 100); do
    grep -q '^slide_step=-411 ' "$TEST_DIR/slide-popup-right.out" 2>/dev/null && break
    sleep 0.05
done
res2="$(grep '^slide_step=-411 ' "$TEST_DIR/slide-popup-right.out" | head -n1)"
[[ "$res2" == *"result=left"* ]] || fail "SlidePopup restore expected left, got $res2"
echo x >> "$TEST_DIR/slide.calls"
read_layout
rect_restored="$(window_rect coppy-popup)"
IFS=, read -r rx ry rw rh <<<"$rect_restored"
[[ "$rx" -eq "$bx" ]] || fail "SlidePopup restore: rx=$rx != $bx"
[[ "$rw" -eq "$bw" ]] || fail "SlidePopup restore: rw=$rw != $bw"

wait "$SLIDE_POPUP_PID" 2>/dev/null || true
wait_for_no_window coppy-popup

echo '  SlidePopup: left edge slides right (x unchanged, width + extra_width)'
gjs -m "$CLIENT_JS" present panel-icon anchor_x=100 anchor_y=300 screen=0 \
    --slide-steps=411 --slide-delay=1500 --stay-ms=500 > "$TEST_DIR/slide-popup-left.out" 2>&1 &
SLIDE_POPUP_LEFT_PID=$!
wait_for_window coppy-popup
wait_for_window_sized coppy-popup
read_layout
rect_before_l="$(window_rect coppy-popup)"
IFS=, read -r bx_l by_l bw_l bh_l <<<"$rect_before_l"

for _ in $(seq 1 100); do
    grep -q '^slide_step=411 ' "$TEST_DIR/slide-popup-left.out" 2>/dev/null && break
    sleep 0.05
done
res3="$(grep '^slide_step=411 ' "$TEST_DIR/slide-popup-left.out" | head -n1)"
[[ "$res3" == *"result=right"* ]] || fail "SlidePopup expected right, got $res3"
echo x >> "$TEST_DIR/slide.calls"
read_layout
rect_after_l="$(window_rect coppy-popup)"
IFS=, read -r ax_l ay_l aw_l ah_l <<<"$rect_after_l"
[[ "$ax_l" -eq "$bx_l" ]] || fail "SlidePopup right: ax=$ax_l != $bx_l"
[[ "$aw_l" -eq $((bw_l + 411)) ]] || fail "SlidePopup right: aw=$aw_l != $((bw_l + 411))"

wait "$SLIDE_POPUP_LEFT_PID" 2>/dev/null || true
wait_for_no_window coppy-popup

echo '  SlidePopup: a left slide clamped at the work area edge restores the original x (TASK-2.3.4-R2)'
gjs -m "$CLIENT_JS" present panel-icon anchor_x=100 anchor_y=300 screen=0 \
    --slide-steps=2200,-2200 --slide-delay=1500 --stay-ms=500 > "$TEST_DIR/slide-popup-clamp.out" 2>&1 &
SLIDE_CLAMP_PID=$!
wait_for_window coppy-popup
wait_for_window_sized coppy-popup
read_layout
IFS=, read -r cbx cby cbw cbh <<<"$(window_rect coppy-popup)"
for _ in $(seq 1 100); do
    grep -q '^slide_step=2200 ' "$TEST_DIR/slide-popup-clamp.out" 2>/dev/null && break
    sleep 0.05
done
res_c1="$(grep '^slide_step=2200 ' "$TEST_DIR/slide-popup-clamp.out" | head -n1)"
[[ "$res_c1" == *"result=left"* ]] || fail "SlidePopup clamp expected left, got $res_c1"
echo x >> "$TEST_DIR/slide.calls"
read_layout
IFS=, read -r cax cay caw cah <<<"$(window_rect coppy-popup)"
[[ "$cax" -eq 0 ]] || fail "SlidePopup clamp: x=$cax, expected the work area's left edge 0"
[[ "$((cax + caw))" -le 2560 ]] || fail "SlidePopup clamp: right edge $((cax + caw)) past the work area (2560)"
for _ in $(seq 1 100); do
    grep -q '^slide_step=-2200 ' "$TEST_DIR/slide-popup-clamp.out" 2>/dev/null && break
    sleep 0.05
done
echo x >> "$TEST_DIR/slide.calls"
read_layout
IFS=, read -r crx cry crw crh <<<"$(window_rect coppy-popup)"
[[ "$crx" -eq "$cbx" ]] || fail "SlidePopup clamp restore: x=$crx != original $cbx"
[[ "$crw" -eq "$cbw" ]] || fail "SlidePopup clamp restore: width=$crw != original $cbw"
wait "$SLIDE_CLAMP_PID" 2>/dev/null || true
wait_for_no_window coppy-popup

echo '  SlidePopup at scale 2x: slides left on second monitor (logical px)'
gjs -m "$SCALE_JS" 1 2 >/dev/null
sleep 0.7
gjs -m "$CLIENT_JS" present panel-icon anchor_x=3200 anchor_y=200 screen=1 \
    --slide-steps=411,-411 --slide-delay=1500 --stay-ms=500 > "$TEST_DIR/slide-popup-2x.out" 2>&1 &
SLIDE_2X_PID=$!
wait_for_window coppy-popup
wait_for_window_sized coppy-popup
read_layout
rect_before_2x="$(window_rect coppy-popup)"
IFS=, read -r bx_2x by_2x bw_2x bh_2x <<<"$rect_before_2x"

for _ in $(seq 1 100); do
    grep -q '^slide_step=411 ' "$TEST_DIR/slide-popup-2x.out" 2>/dev/null && break
    sleep 0.05
done
res_2x1="$(grep '^slide_step=411 ' "$TEST_DIR/slide-popup-2x.out" | head -n1)"
[[ "$res_2x1" == *"result=left"* ]] || fail "SlidePopup 2x expected left, got $res_2x1"
echo x >> "$TEST_DIR/slide.calls"
read_layout
rect_after_2x="$(window_rect coppy-popup)"
IFS=, read -r ax_2x ay_2x aw_2x ah_2x <<<"$rect_after_2x"
[[ "$ax_2x" -eq $((bx_2x - 411)) ]] || fail "SlidePopup 2x left: ax=$ax_2x != $((bx_2x - 411))"
[[ "$aw_2x" -eq $((bw_2x + 411)) ]] || fail "SlidePopup 2x left: aw=$aw_2x != $((bw_2x + 411))"

for _ in $(seq 1 100); do
    grep -q '^slide_step=-411 ' "$TEST_DIR/slide-popup-2x.out" 2>/dev/null && break
    sleep 0.05
done
res_2x2="$(grep '^slide_step=-411 ' "$TEST_DIR/slide-popup-2x.out" | head -n1)"
[[ "$res_2x2" == *"result=left"* ]] || fail "SlidePopup 2x restore expected left, got $res_2x2"
echo x >> "$TEST_DIR/slide.calls"
read_layout
rect_rest_2x="$(window_rect coppy-popup)"
IFS=, read -r rx_2x ry_2x rw_2x rh_2x <<<"$rect_rest_2x"
[[ "$rx_2x" -eq "$bx_2x" ]] || fail "SlidePopup 2x restore: rx=$rx_2x != $bx_2x"
[[ "$rw_2x" -eq "$bw_2x" ]] || fail "SlidePopup 2x restore: rw=$rw_2x != $bw_2x"

wait "$SLIDE_2X_PID" 2>/dev/null || true
wait_for_no_window coppy-popup

echo '  SlidePopup at scale 1.25x: slides left on second monitor (logical px)'
gjs -m "$SCALE_JS" 1 1.25 >/dev/null
sleep 0.7
gjs -m "$CLIENT_JS" present panel-icon anchor_x=3800 anchor_y=200 screen=1 \
    --slide-steps=411,-411 --slide-delay=1500 --stay-ms=500 > "$TEST_DIR/slide-popup-125.out" 2>&1 &
SLIDE_125_PID=$!
wait_for_window coppy-popup
wait_for_window_sized coppy-popup
read_layout
rect_before_125="$(window_rect coppy-popup)"
IFS=, read -r bx_125 by_125 bw_125 bh_125 <<<"$rect_before_125"

for _ in $(seq 1 100); do
    grep -q '^slide_step=411 ' "$TEST_DIR/slide-popup-125.out" 2>/dev/null && break
    sleep 0.05
done
res_1251="$(grep '^slide_step=411 ' "$TEST_DIR/slide-popup-125.out" | head -n1)"
[[ "$res_1251" == *"result=left"* ]] || fail "SlidePopup 1.25x expected left, got $res_1251"
echo x >> "$TEST_DIR/slide.calls"
read_layout
rect_after_125="$(window_rect coppy-popup)"
IFS=, read -r ax_125 ay_125 aw_125 ah_125 <<<"$rect_after_125"
[[ "$ax_125" -eq $((bx_125 - 411)) ]] || fail "SlidePopup 1.25x left: ax=$ax_125 != $((bx_125 - 411))"
[[ "$aw_125" -eq $((bw_125 + 411)) ]] || fail "SlidePopup 1.25x left: aw=$aw_125 != $((bw_125 + 411))"

for _ in $(seq 1 100); do
    grep -q '^slide_step=-411 ' "$TEST_DIR/slide-popup-125.out" 2>/dev/null && break
    sleep 0.05
done
res_1252="$(grep '^slide_step=-411 ' "$TEST_DIR/slide-popup-125.out" | head -n1)"
[[ "$res_1252" == *"result=left"* ]] || fail "SlidePopup 1.25x restore expected left, got $res_1252"
echo x >> "$TEST_DIR/slide.calls"
read_layout
rect_rest_125="$(window_rect coppy-popup)"
IFS=, read -r rx_125 ry_125 rw_125 rh_125 <<<"$rect_rest_125"
[[ "$rx_125" -eq "$bx_125" ]] || fail "SlidePopup 1.25x restore: rx=$rx_125 != $bx_125"
[[ "$rw_125" -eq "$bw_125" ]] || fail "SlidePopup 1.25x restore: rw=$rw_125 != $bw_125"

wait "$SLIDE_125_PID" 2>/dev/null || true
wait_for_no_window coppy-popup

echo '  Criterion 7: OK'

echo '=== Criterion 8: FocusTarget and WriteSelection (TASK-3.1.1) ==='

echo '  8a: a foreign caller is refused on FocusTarget and WriteSelection'
focus_foreign="$(gdbus call --session \
    --dest io.github.smlblr.Coppy.GnomeBridge \
    --object-path /io/github/smlblr/Coppy/GnomeBridge \
    --method io.github.smlblr.Coppy.GnomeBridge1.FocusTarget 2>&1 || true)"
[[ "$focus_foreign" == *"io.github.smlblr.Coppy.Error.AccessDenied"* ]] || \
    fail "8a: foreign FocusTarget was not rejected: $focus_foreign"
write_foreign="$(gdbus call --session \
    --dest io.github.smlblr.Coppy.GnomeBridge \
    --object-path /io/github/smlblr/Coppy/GnomeBridge \
    --method io.github.smlblr.Coppy.GnomeBridge1.WriteSelection \
    'text/plain;charset=utf-8' '[0x41]' 2>&1 || true)"
[[ "$write_foreign" == *"io.github.smlblr.Coppy.Error.AccessDenied"* ]] || \
    fail "8a: foreign WriteSelection was not rejected: $write_foreign"
echo '  8a: OK'

echo '  8b: FocusTarget mints for a foreign window; a newer call expires the token'
gjs -m "$CLIENT_JS" window focus-ft --app-id=io.github.smlblr.CoppyTestFT --stay-ms=0 > "$TEST_DIR/focus-ft.out" 2>&1 &
FOCUS_FT_PID=$!
wait_for_window focus-ft
wait_for_window_sized focus-ft
ts FocusWindow focus-ft >/dev/null
wait_for_focus focus-ft
ft1="$(gjs -m "$CLIENT_JS" focus-target --stay-ms=100 2>&1 || true)"
ft_token1="$(sed -n 's/^focus_target=token=\([0-9][0-9]*\).*/\1/p' <<<"$ft1")"
[[ -n "$ft_token1" && "$ft_token1" -gt 0 ]] || fail "8b: no token minted ($ft1)"
read_layout
wm_ft="$(field 'focus=' | cut -d'|' -f2)"
[[ "$ft1" == *"app_id=io.github.smlblr.CoppyTestFT"* ]] || fail "8b: app id mismatch ($ft1)"
[[ "$ft1" == *"wm_class=$wm_ft"* ]] || fail "8b: wm class mismatch ($ft1, expected $wm_ft)"
paste_out="$(paste_call "$ft_token1" none --stay-ms=100 2>&1 || true)"
[[ "$paste_out" == *"result=focused"* || "$paste_out" == *"result=pasted"* ]] || \
    fail "8b: the minted token did not resolve ($paste_out)"
ft2="$(gjs -m "$CLIENT_JS" focus-target --stay-ms=100 2>&1 || true)"
ft_token2="$(sed -n 's/^focus_target=token=\([0-9][0-9]*\).*/\1/p' <<<"$ft2")"
[[ "$ft_token2" -eq $((ft_token1 + 1)) ]] || fail "8b: second token $ft_token2 != $((ft_token1 + 1))"
paste_out="$(paste_call "$ft_token1" none --stay-ms=100 2>&1 || true)"
[[ "$paste_out" == *"result=no-target"* ]] || fail "8b: the older token still resolved ($paste_out)"
echo '  8b: OK'

echo '  8c: with the app popup focused, FocusTarget answers 0 and keeps the previous token'
gjs -m "$CLIENT_JS" present cursor --call-focus-target --stay-ms=0 > "$TEST_DIR/popup-ft.out" 2>&1 &
FT_POPUP_PID=$!
for _ in $(seq 1 100); do
    grep -q '^result=ok' "$TEST_DIR/popup-ft.out" 2>/dev/null && break
    sleep 0.1
done
ts FocusWindow coppy-popup >/dev/null
wait_for_focus coppy-popup
for _ in $(seq 1 100); do
    grep -q '^focus_target=' "$TEST_DIR/popup-ft.out" 2>/dev/null && break
    sleep 0.1
done
ft3="$(grep '^focus_target=' "$TEST_DIR/popup-ft.out" | tail -n1)"
[[ "$ft3" == "focus_target=token=0 app_id= wm_class=" ]] || fail "8c: the app window answered '$ft3'"
paste_out="$(paste_call "$ft_token2" none --stay-ms=100 2>&1 || true)"
[[ "$paste_out" == *"result=focused"* || "$paste_out" == *"result=pasted"* ]] || \
    fail "8c: the previous token no longer resolves ($paste_out)"
echo '  8c: OK'
kill "$FT_POPUP_PID" 2>/dev/null || true
wait "$FT_POPUP_PID" 2>/dev/null || true
wait_for_no_window coppy-popup

# TASK-3.1.1-R1: any window of the app's process is refused by pid, and while the pid is not yet
# known the popup is refused by its identity.
app_window_focus_target() {
    local title="$1" label="$2" forget="${3:-}"
    rm -f "$TEST_DIR/ft-go"
    gjs -m "$CLIENT_JS" app-window "$title" --when="$TEST_DIR/ft-go" --stay-ms=0 \
        > "$TEST_DIR/app-window-ft.out" 2>&1 &
    local client=$!
    wait_for_window "$title"
    wait_for_window_sized "$title"
    ts FocusWindow "$title" >/dev/null
    wait_for_focus "$title"
    # TASK-2.2.1-R6: hidden from the lists at creation, a window that is not the popup comes back.
    if [[ "$title" != coppy-popup ]]; then
        [[ "$(ts WindowListed "$title")" == "(true,)" ]] || fail "$label: $title is hidden from the window lists"
    fi
    if [[ -n "$forget" ]]; then
        [[ "$(ts ForgetAppPid)" == "(true,)" ]] || fail "$label: the app's pid was not known before"
    fi
    touch "$TEST_DIR/ft-go"
    for _ in $(seq 1 100); do
        grep -q '^focus_target=' "$TEST_DIR/app-window-ft.out" 2>/dev/null && break
        sleep 0.1
    done
    local answer
    answer="$(grep '^focus_target=' "$TEST_DIR/app-window-ft.out" | tail -n1)"
    kill "$client" 2>/dev/null || true
    wait "$client" 2>/dev/null || true
    wait_for_no_window "$title"
    [[ "$answer" == "focus_target=token=0 app_id= wm_class=" ]] || fail "$label: answered '$answer'"
}

echo '  8h: another window of the app process (not the popup) focused, FocusTarget answers 0'
app_window_focus_target coppy-preferences 8h
echo '  8h: OK'

echo '  8i: with the app pid not yet known, the popup is refused by its identity'
app_window_focus_target coppy-popup 8i forget
echo '  8i: OK'

# The three VmRSS numbers AC 5 reports: the second 1 MiB write must not stack a second step.
shell_pid="$(cat "$COPPY_PID_FILE")"
rss_kb() { awk '/VmRSS/ {print $2}' "/proc/$shell_pid/status"; }

echo '  8d: a 1 MiB WriteSelection reads back byte-identical and owns one MIME type'
rss0="$(rss_kb)"
ws_out="$(gjs -m "$CLIENT_JS" write-selection 'text/plain;charset=utf-8' 1048576 \
    --ref="$TEST_DIR/ws-1m.bin" --stay-ms=100 2>&1 || true)"
[[ "$ws_out" == *"write_selection=ok"* ]] || fail "8d: the 1 MiB write answered '$ws_out'"
rss1_raw="$(rss_kb)"
read_out="$(gjs -m "$CLIENT_JS" read-clipboard 'text/plain;charset=utf-8' \
    --out="$TEST_DIR/ws-1m-read.bin" --stay-ms=100 2>&1 || true)"
[[ "$read_out" == *"read=1048576 bytes"* ]] || fail "8d: read-back length ($read_out)"
cmp -s "$TEST_DIR/ws-1m.bin" "$TEST_DIR/ws-1m-read.bin" || fail "8d: read-back differs from the written bytes"
mimes_out="$(gjs -m "$CLIENT_JS" clipboard-mimetypes --stay-ms=100 2>&1 || true)"
[[ "$mimes_out" == "mimetypes=text/plain;charset=utf-8" ]] || fail "8d: mimetypes ($mimes_out)"
# Retention, not garbage lag: GJS collects lazily, so the reads are post-Collect (the raw
# numbers are printed beside them — TASK-3.1.1's RSS criterion).
ts Collect >/dev/null
rss1="$(rss_kb)"
ws2_out="$(gjs -m "$CLIENT_JS" write-selection 'text/plain;charset=utf-8' 1048576 --stay-ms=100 2>&1 || true)"
[[ "$ws2_out" == *"write_selection=ok"* ]] || fail "8d: the second 1 MiB write answered '$ws2_out'"
rss2_raw="$(rss_kb)"
ts Collect >/dev/null
rss2="$(rss_kb)"
ws3_out="$(gjs -m "$CLIENT_JS" write-selection 'text/plain;charset=utf-8' 1048576 --stay-ms=100 2>&1 || true)"
[[ "$ws3_out" == *"write_selection=ok"* ]] || fail "8d: the third 1 MiB write answered '$ws3_out'"
ts Collect >/dev/null
rss3="$(rss_kb)"
delta1=$((rss1 - rss0))
delta2=$((rss2 - rss1))
delta3=$((rss3 - rss2))
echo "  8d: VmRSS before=${rss0}kB after_one=${rss1}kB after_two=${rss2}kB after_three=${rss3}kB (raw after one/two: ${rss1_raw}/${rss2_raw}kB; deltas +${delta1}/+${delta2}/+${delta3}kB)"
echo "  write-selection-rss: before=${rss0}kB after_one=${rss1}kB after_two=${rss2}kB after_three=${rss3}kB"
[[ "$delta2" -lt 1024 && "$delta3" -lt 1024 ]] || \
    fail "8d: a replaced source kept its step (+${delta2}/+${delta3} kB)"
echo '  8d: OK'

echo '  8f: 1,048,577 bytes and a foreign MIME are refused by name; the clipboard keeps its bytes'
big_out="$(gjs -m "$CLIENT_JS" write-selection 'text/plain;charset=utf-8' 1048577 --stay-ms=100 2>&1 || true)"
[[ "$big_out" == *"io.github.smlblr.Coppy.Error.TooLarge"* ]] || fail "8f: 1048577 bytes answered '$big_out'"
jpeg_out="$(gjs -m "$CLIENT_JS" write-selection 'image/jpeg' 64 --stay-ms=100 2>&1 || true)"
[[ "$jpeg_out" == *"io.github.smlblr.Coppy.Error.InvalidArgument"* ]] || fail "8f: image/jpeg answered '$jpeg_out'"
read_out="$(gjs -m "$CLIENT_JS" read-clipboard 'text/plain;charset=utf-8' \
    --out="$TEST_DIR/ws-after-refuse.bin" --stay-ms=100 2>&1 || true)"
[[ "$read_out" == *"read=1048576 bytes"* ]] || fail "8f: read-back length ($read_out)"
cmp -s "$TEST_DIR/ws-1m.bin" "$TEST_DIR/ws-after-refuse.bin" || fail "8f: the refused writes changed the clipboard"
echo '  8f: OK'

echo '  8e: an image/png of known bytes round-trips'
png_out="$(gjs -m "$CLIENT_JS" write-selection 'image/png' 65536 --ref="$TEST_DIR/ws-png.bin" --stay-ms=100 2>&1 || true)"
[[ "$png_out" == *"write_selection=ok"* ]] || fail "8e: the png write answered '$png_out'"
read_out="$(gjs -m "$CLIENT_JS" read-clipboard 'image/png' --out="$TEST_DIR/ws-png-read.bin" --stay-ms=100 2>&1 || true)"
[[ "$read_out" == *"read=65536 bytes"* ]] || fail "8e: read-back length ($read_out)"
cmp -s "$TEST_DIR/ws-png.bin" "$TEST_DIR/ws-png-read.bin" || fail "8e: read-back differs from the written bytes"
echo '  8e: OK'

echo '  8g: a zero-byte text write — its result recorded for TASK-3.1.2'
zero_out="$(gjs -m "$CLIENT_JS" write-selection 'text/plain;charset=utf-8' 0 --stay-ms=100 2>&1 || true)"
if [[ "$zero_out" == *"write_selection=ok"* ]]; then
    read_out="$(gjs -m "$CLIENT_JS" read-clipboard 'text/plain;charset=utf-8' \
        --out="$TEST_DIR/ws-zero.bin" --stay-ms=100 2>&1 || true)"
    [[ "$read_out" == *"read=0 bytes"* ]] || fail "8g: zero-byte write read back as '$read_out'"
    echo '  8g: OK (owner set with zero bytes; read back 0 bytes)'
else
    [[ "$zero_out" == *"io.github.smlblr.Coppy.Error."* ]] || fail "8g: neither ok nor a named error ($zero_out)"
    echo "  8g: OK (refused — ${zero_out//$'\n'/ })"
fi

kill "$FOCUS_FT_PID" 2>/dev/null || true
wait "$FOCUS_FT_PID" 2>/dev/null || true
wait_for_no_window focus-ft
echo '  Criterion 8: OK'

kill -TERM "$HOLDER_PID" 2>/dev/null || true
wait "$HOLDER_PID" 2>/dev/null || true
kill -TERM "$MONITOR_PID" 2>/dev/null || true
wait "$MONITOR_PID" 2>/dev/null || true
echo '  Criterion R3 (TASK-2.2.1-R3): the popup stays on screen when the pointer is at the bottom edge'
# The 5e case leaves its client running: a stale coppy-popup would answer for ours.
kill_client
wait_for_no_window coppy-popup
read_layout
bottom_work="$(field 'work=0:')"
IFS=, read -r wx wy ww wh <<<"$bottom_work"
bottom_pointer=$((wy + wh - 10))
ts WarpPointer 900 "$bottom_pointer" >/dev/null
sleep 0.3
ts ArmPopupObserver >/dev/null
# The real popup maps small and grows as its list allocates: --grow=800 reproduces that growth.
gjs -m "$CLIENT_JS" present cursor --grow-steps=650,750,800 --grow-after=700 --stay-ms=9000 > "$TEST_DIR/present-bottom.out" 2>&1 &
LAST_CLIENT_PID=$!
for _ in $(seq 1 100); do
    grep -q '^result=' "$TEST_DIR/present-bottom.out" 2>/dev/null && break
    sleep 0.1
done
grep -q '^result=ok' "$TEST_DIR/present-bottom.out" || fail "bottom-edge: $(cat "$TEST_DIR/present-bottom.out")"
# Past the last growth step and the 50 ms settle that re-clamps at the new size.
sleep 3.0
read_layout
bottom_rect="$(window_rect coppy-popup)"
IFS=, read -r bx by bw bh <<<"$bottom_rect"
echo "    bottom-edge: work=$bottom_work pointer=900,$bottom_pointer frame=$bottom_rect"
[[ -n "$bottom_rect" ]] || fail "bottom-edge: the popup never appeared"
(( bh >= 700 )) || fail "bottom-edge: the window never grew to the requested height (h=$bh)"
(( by >= wy )) || fail "bottom-edge: top $by is above the work area $wy"
(( by + bh <= wy + wh )) || fail "bottom-edge: bottom $((by + bh)) is below the work area $((wy + wh))"
kill_client
wait_for_no_window coppy-popup
echo '  Criterion R3: OK'

echo '  Criterion C-092: a popup closed while its re-clamp waits does not crash the shell'
gjs -m "$CLIENT_JS" present cursor --grow-steps=500 --grow-after=600 --stay-ms=2500 > "$TEST_DIR/present-closed.out" 2>&1 &
LAST_CLIENT_PID=$!
wait_for_window coppy-popup
# Shrinking at the bottom edge calls for a move; a growing window Mutter keeps on screen itself.
ts CloseWhenResized coppy-popup 500 >/dev/null
wait_for_no_window coppy-popup
sleep 0.3
kill -0 "$(cat "$COPPY_PID_FILE")" 2>/dev/null || fail "closed before the re-clamp: GNOME Shell crashed"
kill_client
echo '  Criterion C-092: OK'

echo '  Criterion R4 (TASK-2.2.1-R4): a widening after the opening is not re-clamped'
# Near the right edge, so a re-clamp at the widened size would have to move the popup left.
ts WarpPointer $((wx + ww - 600)) 300 >/dev/null
sleep 0.3
reclamps_before="$(grep -c 'coppy: placement re-clamp' "$COPPY_SHELL_LOG" || true)"
gjs -m "$CLIENT_JS" present cursor --widen=861@1200 --stay-ms=4000 > "$TEST_DIR/present-widen.out" 2>&1 &
LAST_CLIENT_PID=$!
for _ in $(seq 1 100); do
    grep -q '^result=' "$TEST_DIR/present-widen.out" 2>/dev/null && break
    sleep 0.1
done
grep -q '^result=ok' "$TEST_DIR/present-widen.out" || fail "widen: $(cat "$TEST_DIR/present-widen.out")"
sleep 0.4
read_layout
IFS=, read -r ox _ ow _ <<<"$(window_rect coppy-popup)"
sleep 1.6
read_layout
IFS=, read -r nx _ nw _ <<<"$(window_rect coppy-popup)"
echo "    widen: before x=$ox w=$ow, after x=$nx w=$nw"
(( nw > ow )) || fail "widen: the window never widened ($ow -> $nw)"
(( nx == ox )) || fail "widen: x moved from $ox to $nx"
reclamps_after="$(grep -c 'coppy: placement re-clamp' "$COPPY_SHELL_LOG" || true)"
(( reclamps_after == reclamps_before )) || fail "widen: a re-clamp ran after the opening"
kill_client
wait_for_no_window coppy-popup
# The real preview slides before it widens, as early as 200 ms after the opening: the slide
# itself must end the watch (second test review, L5).
reclamps_before="$(grep -c 'coppy: placement re-clamp' "$COPPY_SHELL_LOG" || true)"
echo x >> "$TEST_DIR/slide.calls"
gjs -m "$CLIENT_JS" present cursor --slide-steps=411 --slide-delay=300 --stay-ms=3000 > "$TEST_DIR/present-slide.out" 2>&1 &
LAST_CLIENT_PID=$!
for _ in $(seq 1 100); do
    grep -q '^result=' "$TEST_DIR/present-slide.out" 2>/dev/null && break
    sleep 0.1
done
grep -q '^result=ok' "$TEST_DIR/present-slide.out" || fail "slide: $(cat "$TEST_DIR/present-slide.out")"
sleep 1.5
read_layout
echo "    slide: $(window_rect coppy-popup)"
reclamps_after="$(grep -c 'coppy: placement re-clamp' "$COPPY_SHELL_LOG" || true)"
(( reclamps_after == reclamps_before )) || fail "slide: a re-clamp undid the slide"
kill_client
wait_for_no_window coppy-popup
echo '  Criterion R4: OK'

echo '=== Criterion 9: the panel button (TASK-3.2.4-R3) ==='
PANEL_CLIENT_JS="$REPO_ROOT/tests/support/panel-client.js"
PANEL_OUT="$TEST_DIR/panel.out"
PANEL_CMD="$TEST_DIR/panel.cmd"
: > "$PANEL_OUT"; : > "$PANEL_CMD"
panel_state() { ts_str PanelState; }
panel_field() { printf '%s' "$1" | tr ';' '\n' | sed -e 's/^ *//' -e 's/ *$//' | sed -n "s/^$2=//p" | head -n1; }
wait_panel() {  # wait_panel <field> <value>
    local state
    for _ in $(seq 1 100); do
        state="$(panel_state)"
        [[ "$(panel_field "$state" "$1")" == "$2" ]] && return 0
        sleep 0.05
    done
    fail "panel: $1 never became $2 ($state)"
}
panel_cmd() { echo "$1" >> "$PANEL_CMD"; }
signals_of() { grep -c "^signal $1" "$PANEL_OUT" || true; }

echo '  SetPanelIcon: a foreign caller is refused'
foreign="$(gjs -m "$PANEL_CLIENT_JS" foreign 2>&1 || true)"
[[ "$foreign" == *"io.github.smlblr.Coppy.Error.AccessDenied"* ]] || fail "panel foreign caller: $foreign"
[[ "$(panel_field "$(panel_state)" exists)" == false ]] || fail "panel: a foreign caller made a button"

gjs -m "$PANEL_CLIENT_JS" listen 120 "$PANEL_OUT" "$PANEL_CMD" > "$TEST_DIR/panel.log" 2>&1 &
PANEL_PID=$!
wait_panel exists true
state="$(panel_state)"
echo "    state: $state"
[[ "$(panel_field "$state" count)" == 1 ]] || fail "panel: not exactly one button ($state)"
[[ "$(panel_field "$state" items)" == "Open Coppy|Pause capture|Ignore next copy|Preferences…|Quit" ]] || fail "panel: menu rows ($state)"
[[ "$(panel_field "$state" icon)" == io.github.smlblr.Coppy-panel-symbolic ]] || fail "panel: icon ($state)"
# Level with the AppIndicator tray icons (10 px each side of the glyph); 60 px before TASK-3.2.4-R4.
(( "$(panel_field "$state" width)" <= 44 )) || fail "panel: the button is wider than a tray icon ($state)"

echo '  a primary click emits PanelIconActivated and opens no menu'
ts PanelClick 1 >/dev/null
sleep 0.3
[[ "$(signals_of PanelIconActivated)" == 1 ]] || fail "panel: left click did not emit once ($(cat "$PANEL_OUT"))"
line="$(grep '^signal PanelIconActivated' "$PANEL_OUT" | tail -n1)"
[[ "$line" =~ x=([0-9]+)\ y=([0-9]+) ]] || fail "panel: anchor missing ($line)"
(( BASH_REMATCH[2] > 0 )) || fail "panel: the anchor is not below the top bar's top edge ($line)"
[[ "$(panel_field "$(panel_state)" open)" == false ]] || fail "panel: a left click opened the menu"
[[ "$(signals_of PanelMenuActivated)" == 0 ]] || fail "panel: a left click emitted a menu action"

echo '  a secondary click opens the menu and emits nothing'
ts PanelClick 3 >/dev/null
sleep 0.3
[[ "$(panel_field "$(panel_state)" open)" == true ]] || fail "panel: a right click did not open the menu ($(panel_state))"
[[ "$(signals_of PanelIconActivated)" == 1 && "$(signals_of PanelMenuActivated)" == 0 ]] || fail "panel: a right click emitted a signal"

echo '  each menu row emits its action; Open Coppy is the left click again'
ts PanelMenuActivate 1 >/dev/null; sleep 0.2
ts PanelMenuActivate 2 >/dev/null; sleep 0.2
ts PanelMenuActivate 3 >/dev/null; sleep 0.2
ts PanelMenuActivate 4 >/dev/null; sleep 0.2
for action in pause ignore-next preferences quit; do
    grep -q "^signal PanelMenuActivated action=$action$" "$PANEL_OUT" || fail "panel: row $action emitted nothing ($(cat "$PANEL_OUT"))"
done
ts PanelMenuActivate 0 >/dev/null; sleep 0.2
[[ "$(signals_of PanelIconActivated)" == 2 ]] || fail "panel: Open Coppy did not emit PanelIconActivated"

echo '  a middle click pauses'
before="$(grep -c 'action=pause$' "$PANEL_OUT" || true)"
ts PanelClick 2 >/dev/null; sleep 0.3
[[ "$(grep -c 'action=pause$' "$PANEL_OUT" || true)" == $((before + 1)) ]] || fail "panel: middle click did not pause"

echo '  the paused flag, icon and label follow SetPanelIcon'
panel_cmd paused=true
panel_cmd icon=io.github.smlblr.Coppy-panel-coppy-paused-symbolic
panel_cmd label=hello
wait_panel label hello
state="$(panel_state)"
[[ "$(panel_field "$state" checked)" == 01000 ]] || fail "panel: Pause capture not checked ($state)"
# Every row reserves the check mark's column, so the checked row's text is not the only one shifted.
[[ "$(panel_field "$state" aligned)" == 1 ]] || fail "panel: a row has no ornament column ($state)"
[[ "$(panel_field "$state" icon)" == *paused-symbolic ]] || fail "panel: icon did not follow ($state)"
panel_cmd paused=false
panel_cmd label=
wait_panel checked 00000
# Ignore next copy has its own check mark and does not borrow Pause's.
panel_cmd ignore-next=true
wait_panel checked 00100
panel_cmd ignore-next=false
wait_panel checked 00000

echo '  a bad value refuses the whole call and leaves the button as it was'
panel_cmd bad-icon
panel_cmd bad-menu
for _ in $(seq 1 60); do grep -q '^result bad-menu' "$PANEL_OUT" && break; sleep 0.05; done
grep -q '^result bad-icon error:io.github.smlblr.Coppy.Error.InvalidArgument' "$PANEL_OUT" || fail "panel: bad icon ($(cat "$PANEL_OUT"))"
grep -q '^result bad-menu error:io.github.smlblr.Coppy.Error.InvalidArgument' "$PANEL_OUT" || fail "panel: bad menu"
[[ "$(panel_field "$(panel_state)" icon)" == *paused-symbolic ]] || fail "panel: a refused call changed the icon"

echo '  visible=false removes the button, visible=true brings it back'
panel_cmd visible=false
wait_panel exists false
[[ "$(panel_field "$(panel_state)" count)" == 0 ]] || fail "panel: hidden but still in the panel"
panel_cmd visible=true
wait_panel exists true

echo '  a screen lock (disable, enable) leaves exactly one button once the app asks again'
gnome-extensions disable coppy@smlblr.github.io
sleep 0.5
[[ "$(panel_field "$(panel_state)" exists)" == false ]] || fail "panel: the button survived disable()"
gnome-extensions enable coppy@smlblr.github.io
for _ in $(seq 1 100); do gdbus call --session --dest io.github.smlblr.Coppy.GnomeBridge --object-path /io/github/smlblr/Coppy/GnomeBridge --method org.freedesktop.DBus.Properties.Get io.github.smlblr.Coppy.GnomeBridge1 ProtocolVersion >/dev/null 2>&1 && break; sleep 0.1; done
sleep 0.5
panel_cmd visible=true
wait_panel exists true
[[ "$(panel_field "$(panel_state)" count)" == 1 ]] || fail "panel: not exactly one button after a lock cycle ($(panel_state))"

echo '  the app going away removes the button'
panel_cmd quit
wait "$PANEL_PID" 2>/dev/null || true
wait_panel exists false
echo '  Criterion 9: OK'

echo "All popup bridge criteria verified successfully."
INNER

sed -i "s|__REPO__|$REPO_ROOT|g; s|__TMP__|$TMP_DIR|g" "$TMP_DIR/inner.sh" "$TMP_DIR/expected.js"

echo "=== Running check-popup-bridge (criteria 5a-h, 6 and 8) ==="
COPPY_DEBUG_TIMING=1 "$SCRIPT_DIR/headless-shell.sh" \
    --log "$SHELL_LOG" \
    --virtual-monitor 1920x1080 \
    --virtual-monitor 2560x1440 \
    --extension coppy-test-source@smlblr.github.io \
    -- bash "$TMP_DIR/inner.sh"

echo "=== timing lines: one per call with COPPY_DEBUG_TIMING=1 (TASK-2.2.1, TASK-2.2.2 criterion 6) ==="
count_lines() { grep -c "$1" "$SHELL_LOG" || true; }
want_short="$(grep -c '"signal":"ShortcutActivated"' "$TMP_DIR/inner/signals.jsonl" || true)"
want_paste="$(wc -l < "$TMP_DIR/inner/paste.calls")"
want_term="$(wc -l < "$TMP_DIR/inner/terminal.calls")"
want_slide="$(wc -l < "$TMP_DIR/inner/slide.calls")"
[[ "$(count_lines 'coppy: timing ShortcutActivated ')" -eq "$want_short" ]] || { echo "FAIL: ShortcutActivated timing lines != $want_short"; exit 1; }
[[ "$(count_lines 'coppy: timing ReturnFocusAndPaste .*send_us=')" -eq "$want_paste" ]] || { echo "FAIL: ReturnFocusAndPaste timing lines != $want_paste"; exit 1; }
[[ "$(count_lines 'coppy: timing TargetIsTerminal ')" -eq "$want_term" ]] || { echo "FAIL: TargetIsTerminal timing lines != $want_term"; exit 1; }
[[ "$(count_lines 'coppy: timing SlidePopup ')" -eq "$want_slide" ]] || { echo "FAIL: SlidePopup timing lines != $want_slide"; exit 1; }
[[ "$(count_lines 'coppy: timing PresentPopup ')" -ge 1 ]] || { echo "FAIL: no PresentPopup timing line"; exit 1; }
echo "  OK: $want_short shortcut, $want_paste paste, $want_term terminal, $want_slide slide lines"

echo "=== without COPPY_DEBUG_TIMING: no timing line ==="
QUIET_LOG="$TMP_DIR/quiet.log"
cat > "$TMP_DIR/quiet.sh" <<QUIET
set -euo pipefail
# The harness waits for the product extension only; the test source exports its name a beat later.
gdbus wait --session --timeout 10 io.github.smlblr.CoppyTestSource
gdbus call --session --dest io.github.smlblr.CoppyTestSource --object-path /io/github/smlblr/CoppyTestSource --method io.github.smlblr.CoppyTestSource1.TriggerShortcut >/dev/null
gjs -m "$REPO_ROOT/tests/support/popup-client.js" terminal 0 --stay-ms=100 | grep -q terminal=
QUIET
COPPY_DEBUG_TIMING= "$SCRIPT_DIR/headless-shell.sh" --log "$QUIET_LOG" \
    --extension coppy-test-source@smlblr.github.io -- bash "$TMP_DIR/quiet.sh"
if grep -q 'coppy: timing' "$QUIET_LOG"; then echo "FAIL: timing lines without the variable"; exit 1; fi
echo "  OK"

echo "=== check-popup-bridge passed ==="
