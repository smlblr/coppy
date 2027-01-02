#!/usr/bin/env bash
# Headless render verification for SCR-01 Popup (TASK-2.3.2; Criterion 4)
# and second-launch toggle & notification checks (TASK-2.3.3; Criterion 6 / TASK-2.3.3-R1).
set -euo pipefail
source "$(dirname "$(realpath "${BASH_SOURCE[0]}")")/target-exec.sh"; coppy_desktop_gate gnome-only "runs in headless GNOME Shell; the KDE popup checks come with Phase-5.2"; coppy_reexec_in_target "$(realpath "$0")" "$@"

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
source "$REPO_ROOT/scripts/local-env.sh"

cd "$REPO_ROOT"
TARGET_DIR="$("$SCRIPT_DIR/target-dir.sh")"
export CARGO_TARGET_DIR="$TARGET_DIR"

cargo build ${COPPY_APP_FEATURES:-} -p coppy --bin coppy
APP_BIN="$TARGET_DIR/debug/coppy"
export PATH="$(dirname "$APP_BIN"):$PATH"

cargo build --release -p coppy-core --example coppy-fixture
FIXTURE_BIN="$TARGET_DIR/release/examples/coppy-fixture"
if [[ ! -x "$FIXTURE_BIN" ]]; then
    FIXTURE_BIN="$TARGET_DIR/release/coppy-fixture"
fi

TMP_DATA_DIR="$(mktemp -d -t coppy-popup-data.XXXXXX)"
"$FIXTURE_BIN" --dir "$TMP_DATA_DIR/coppy" --items 10000 --pins 20

TEST_BIN="$(cargo test ${COPPY_APP_FEATURES:-} -p coppy --bin coppy --no-run --message-format=json 2>/dev/null | jq -r 'select(.profile.test == true) | .executable' | grep -v '^null$' | tail -n 1)"
if [[ -z "$TEST_BIN" || ! -x "$TEST_BIN" ]]; then
    echo "Failed to compile/locate test binary" >&2
    exit 1
fi

SCHEMA_DIR="$(dirname "$(find -L "$TARGET_DIR" -path '*coppy-*/out/schemas/gschemas.compiled' | head -1)")"

TMP_RUNNER="$(mktemp -t check-popup-inner.XXXXXX.sh)"
cleanup() {
    rm -f "$TMP_RUNNER" 2>/dev/null || true
    rm -rf "$TMP_DATA_DIR" 2>/dev/null || true
}
trap cleanup EXIT INT TERM

cat > "$TMP_RUNNER" << 'INNER_EOF'
#!/usr/bin/env bash
# Every step asserts; nothing here may mask a failure (TASK-2.3.2-R2, TASK-2.3.3-R2, TASK-2.3.4-R2).
set -euo pipefail

TEST_BIN="$1"
APP_BIN="$2"
export GSETTINGS_SCHEMA_DIR="$3"
DATA_DIR="$4"
CLIENT_JS="$5"
DESKTOP_FILE="$6"

TS_DEST=io.github.smlblr.CoppyTestSource
TS_PATH=/io/github/smlblr/CoppyTestSource
TS_IFACE=io.github.smlblr.CoppyTestSource1
APP_DEST=io.github.smlblr.Coppy
APP_PATH=/io/github/smlblr/Coppy

fail() { echo "CHECK FAILED: $*" >&2; [[ -n "${APP_LOG:-}" && -f "$APP_LOG" ]] && tail -40 "$APP_LOG" >&2; exit 1; }
ts() { gdbus call --session --dest "$TS_DEST" --object-path "$TS_PATH" --method "$TS_IFACE.$1" "${@:2}"; }
layout() { ts Layout; }
popup_rect() {
    layout | tr ';' '\n' | sed -e 's/^ *//' -e 's/ *$//' | sed -n 's/^window=coppy-popup|//p' | head -n1 | cut -d'|' -f1 | tr 'x' ','
}
focus_field() { layout | tr ';' '\n' | sed -e 's/^ *//' -e 's/ *$//' | sed -n 's/^focus=//p' | head -n1; }
toggle() { gdbus call --session --dest "$APP_DEST" --object-path "$APP_PATH" --method io.github.smlblr.Coppy.App1.TogglePopup >/dev/null; }
wait_rect() {
    local r=""
    for _ in $(seq 1 100); do r="$(popup_rect)"; [[ -n "$r" && "$(cut -d, -f3 <<<"$r")" -gt 0 ]] && { printf '%s' "$r"; return 0; }; sleep 0.05; done
    return 1
}
wait_no_popup() { for _ in $(seq 1 100); do [[ -z "$(popup_rect)" ]] && return 0; sleep 0.05; done; return 1; }
start_app() {
    APP_LOG="$(mktemp -p "$DATA_DIR" app.log.XXXXXX)"
    XDG_DATA_HOME="$DATA_DIR" COPPY_HISTORY_SIZE=65535 RUST_LOG=coppy=debug,info "$APP_BIN" >"$APP_LOG" 2>&1 &
    APP_PID=$!
    for _ in $(seq 1 100); do grep -Fq "bridge state: Ok" "$APP_LOG" && return 0; sleep 0.1; done
    fail "the app never reached bridge state: Ok"
}
stop_app() { kill "$APP_PID" 2>/dev/null || true; wait "$APP_PID" 2>/dev/null || true; }

echo "=== Criterion 5 (TASK-2.3.2): shortcut opening, fixture, placement, focus, drag, focus loss ==="
start_app
ts WarpPointer 500 300 >/dev/null
sleep 0.2
ts TriggerShortcut >/dev/null
rect="$(wait_rect)" || fail "the popup did not appear on TriggerShortcut"
IFS=, read -r px py pw ph <<<"$rect"
# cursor placement (§5.9, placement.js): top-left 16 px past the pointer (C-028), kept inside the work area.
IFS=, read -r wx wy ww wh <<<"$(layout | tr ';' '\n' | sed -e 's/^ *//' -e 's/ *$//' | sed -n 's/^work=0://p' | head -n1)"
# The window can be read in the instant between its mapping and the shell's placement, and it keeps
# growing a few px after that on 4.18 (TASK-4.3.3): re-read, with the clamp recomputed from its height.
for _ in $(seq 1 50); do
    ex=$(( 516 < wx + ww - pw ? 516 : wx + ww - pw )); ey=$(( 316 < wy + wh - ph ? 316 : wy + wh - ph ))
    (( px >= ex - 1 && px <= ex + 1 && py >= ey - 1 && py <= ey + 1 )) && break
    sleep 0.05
    IFS=, read -r px py pw ph <<<"$(popup_rect)"
done
ex=$(( 516 < wx + ww - pw ? 516 : wx + ww - pw )); ey=$(( 316 < wy + wh - ph ? 316 : wy + wh - ph ))
(( px >= ex - 1 && px <= ex + 1 && py >= ey - 1 && py <= ey + 1 )) || fail "popup at $px,$py, expected $ex,$ey ($(layout))"
for _ in $(seq 1 50); do [[ "$(focus_field)" == *"coppy-popup"* ]] && break; sleep 0.05; done
[[ "$(focus_field)" == *"coppy-popup"* ]] || fail "the popup is not the focused window: $(focus_field)"
for _ in $(seq 1 50); do grep -q 'popup opened rows=10020' "$APP_LOG" && break; sleep 0.05; done
grep -q 'popup opened rows=10020' "$APP_LOG" || fail "the popup did not open on the 10,000 + 20 fixture"
# The `blocking` pool's last idle thread wakes every 500 ms forever; the app's own session-bus
# connect keeps the pool from starting (TASK-2.4.2, §14 idle CPU).
! grep -qx 'blocking-[0-9]*' /proc/"$APP_PID"/task/*/comm || fail "a blocking-N pool thread is running: $(cat /proc/"$APP_PID"/task/*/comm | tr '\n' ' ')"

# A scripted window grab makes GNOME Shell 48.7 segfault in its headless run (libmutter asserts on a missing
# logical monitor, then crashes), so the drag and last-position steps wait for a real 48 session (C-071).
if [[ "$(gnome-shell --version | awk '{split($3, v, "."); print v[1]}')" == 48 ]]; then
    echo "SKIPPED drag and last-position: the GNOME 48.7 headless shell crashes on a scripted window grab (MC-69)"
else
    before_pos="$(gsettings get io.github.smlblr.Coppy window-position)"
    # The scripted drag lasts ~200 ms; a move request the app answers after the release is ignored.
    sleep 1
    ts DragPopup -- 120 -60 >/dev/null
    for _ in $(seq 1 50); do [[ "$(gsettings get io.github.smlblr.Coppy window-position)" != "$before_pos" ]] && break; sleep 0.05; done
    after_pos="$(gsettings get io.github.smlblr.Coppy window-position)"
    [[ "$after_pos" != "$before_pos" ]] || fail "DragPopup did not write window-position (still $before_pos)"

    # last-position reopens where the drag left it: PopupMoved's stored point and PresentPopup's
    # placement must agree on which corner they mean (M2 milestone test review 4).
    # last-position reopens with its top-middle on the point PopupMoved stored (§5.9): the two must
    # agree on which point they mean (M2 milestone test review 4). The stored point is the list's,
    # so a preview opened during the drag does not count (C-089).
    read -r ecx ey < <(awk -v p="$after_pos" -v wx="$wx" -v wy="$wy" -v ww="$ww" -v wh="$wh" 'BEGIN {
        gsub(/[()]/, "", p); split(p, v, ", *"); printf "%d %d\n", wx + v[1] * ww + 0.5, wy + v[2] * wh + 0.5 }')
    toggle
    wait_no_popup || fail "TogglePopup did not hide the popup"
    gsettings set io.github.smlblr.Coppy popup-position last-position
    toggle
    IFS=, read -r lx ly lw _ <<<"$(wait_rect)" || fail "the popup did not reopen in last-position mode"
    for _ in $(seq 1 50); do
        lcx=$(( lx + lw / 2 ))
        (( lcx >= ecx - 2 && lcx <= ecx + 2 && ly >= ey - 1 && ly <= ey + 1 )) && break
        sleep 0.05
        IFS=, read -r lx ly lw _ <<<"$(popup_rect)"
    done
    lcx=$(( lx + lw / 2 ))
    (( lcx >= ecx - 2 && lcx <= ecx + 2 && ly >= ey - 1 && ly <= ey + 1 )) \
        || fail "last-position reopened centred at $lcx,$ly, window-position $after_pos means $ecx,$ey"
    gsettings reset io.github.smlblr.Coppy popup-position
fi

gjs -m "$CLIENT_JS" window other --app-id=io.github.smlblr.CoppyOther --stay-ms=0 >/dev/null 2>&1 &
OTHER_PID=$!
for _ in $(seq 1 100); do layout | grep -q 'window=other|' && break; sleep 0.05; done
ts FocusWindow other >/dev/null
wait_no_popup || fail "the popup did not hide on focus loss"
kill "$OTHER_PID" 2>/dev/null || true; wait "$OTHER_PID" 2>/dev/null || true

echo "=== Criterion 6 (TASK-2.3.3): second launch toggles and exits 0 ==="
code=0; second="$("$APP_BIN" 2>&1)" || code=$?
(( code == 0 )) || fail "second launch exited $code"
[[ "$second" == *"Coppy is already running"* ]] || fail "second launch printed: $second"
wait_rect >/dev/null || fail "the second launch did not show the popup"
code=0; third="$("$APP_BIN" 2>&1)" || code=$?
(( code == 0 )) || fail "third launch exited $code"
wait_no_popup || fail "the third launch did not hide the popup"
stop_app

echo "=== Criterion 6 (TASK-2.3.3): GNOME Shell accepts the notification only with the desktop entry ==="
note() {
    gdbus call --session --dest org.gtk.Notifications --object-path /org/gtk/Notifications \
        --method org.gtk.Notifications.AddNotification "io.github.smlblr.Coppy" "paste-failed" \
        "{'title': <'Copied — press Ctrl+V to paste'>}" 2>&1
}
# Without the entry first (--no-desktop-entry): once looked up, the shell keeps the app after its file goes.
out="$(note || true)"
[[ "$out" == *"InvalidApp"* ]] || fail "without the desktop entry AddNotification answered: $out"
mkdir -p "$XDG_DATA_HOME/applications"
# GLib of 46 and 48 skips an entry whose program is not installed.
sed "s#^Exec=.*#Exec=$APP_BIN#" "$DESKTOP_FILE" >"$XDG_DATA_HOME/applications/$(basename "$DESKTOP_FILE")"
# 46 rescans its menu tree after a delay a loaded container stretches past 5 s (TASK-4.3.3).
for _ in $(seq 1 150); do out="$(note || true)"; [[ "$out" == "()" ]] && break; sleep 0.1; done
[[ "$out" == "()" ]] || fail "with the desktop entry AddNotification answered: $out"

echo "=== TASK-3.3.1-R1: Preferences is Coppy's in the dock, with no other Coppy window open ==="
# A parentless dialog's window is not the GtkApplication's: only the program name ties it to the
# entry. Welcome would tie it by pid, so it stays closed. Checked while the entry is loaded: removed
# and copied back, the shell matched the window to nothing (`window:N`, 2026-10-31).
gsettings set io.github.smlblr.Coppy welcome-shown true
start_app
for _ in $(seq 1 100); do [[ "$(ts PanelState)" == *"Preferences…"* ]] && break; sleep 0.05; done
ts PanelMenuActivate 3 >/dev/null
apps=""
for _ in $(seq 1 100); do apps="$(ts WindowApps)"; [[ "$apps" == *"Preferences|"* ]] && break; sleep 0.05; done
[[ "$apps" == *'Preferences|io.github.smlblr.Coppy|io.github.smlblr.Coppy.desktop'* ]] \
    || fail "Preferences is not matched to Coppy's entry: $apps"
# C-078: the first Preferences has the focus, so the dock highlights Coppy's entry.
for _ in $(seq 1 60); do apps="$(ts WindowApps)"; [[ "$apps" == *"|focus=true|focus_app=io.github.smlblr.Coppy.desktop"* ]] && break; sleep 0.05; done
[[ "$apps" == *"Preferences|"*"|focus=true|focus_app=io.github.smlblr.Coppy.desktop"* ]] \
    || fail "the focused Preferences does not make Coppy the focused app: $apps"

echo "=== C-076: Preferences again from the panel menu raises the open window, still listed ==="
# One string of newline-separated rows inside a gdbus tuple: the escapes are split before matching.
prefs_line() { ts WindowApps | sed 's/\\n/\n/g' | grep -o "Preferences|[^']*" || true; }
first=""
for _ in $(seq 1 60); do first="$(prefs_line)"; [[ "$first" == *"|listed=true|"* ]] && break; sleep 0.05; done
gjs -m "$CLIENT_JS" window other --app-id=io.github.smlblr.CoppyOther --stay-ms=0 >/dev/null 2>&1 &
OTHER_PID=$!
for _ in $(seq 1 100); do layout | grep -q 'window=other|' && break; sleep 0.05; done
ts FocusWindow other >/dev/null
for _ in $(seq 1 40); do [[ "$(prefs_line)" == *"focus=false"* ]] && break; sleep 0.05; done
# Without this, a Preferences that never lost the focus passes the raise below without anything being raised.
[[ "$(prefs_line)" == *"focus=false"* ]] || fail "the other window did not take the focus from Preferences: $(prefs_line)"
ts PanelMenuActivate 3 >/dev/null
again=""
for _ in $(seq 1 60); do again="$(prefs_line)"; [[ "$again" == *"focus=true"* ]] && break; sleep 0.05; done
sleep 0.5
again="$(prefs_line)"
[[ "$(grep -c . <<<"$again")" == 1 ]] || fail "more than one Preferences window: $again"
[[ "${again%%|focus=*}" == "${first%%|focus=*}" ]] || fail "Preferences was made anew: $first -> $again"
[[ "$again" == *"|listed=true|focus=true|"* ]] || fail "the open Preferences was not raised and listed: $again"
echo "    raised: $again"
kill "$OTHER_PID" 2>/dev/null || true; wait "$OTHER_PID" 2>/dev/null || true
stop_app

echo "=== TASK-5.1.1: with Welcome open, the panel drops the popup in, and Preferences takes the focus ==="
if (( $(gnome-shell --version | awk '{split($3, v, "."); print v[1]}') < 50 )); then
    echo "SKIPPED Welcome open: 46 and 48 have no panel drop-in (C-080) and a headless seat gives no window the keyboard (C-072)"
else
    gsettings reset io.github.smlblr.Coppy welcome-shown
    start_app
    for _ in $(seq 1 100); do [[ "$(ts WindowApps)" == *"Welcome to Coppy|"* ]] && break; sleep 0.05; done
    [[ "$(ts WindowApps)" == *"Welcome to Coppy|"* ]] || fail "precondition: Welcome did not open on a first start: $(ts WindowApps)"
    for _ in $(seq 1 100); do [[ "$(ts PanelState)" == *"Preferences…"* ]] && break; sleep 0.05; done
    ts ArmPopupObserver >/dev/null
    ts PanelClick 1 >/dev/null
    wait_rect >/dev/null || fail "the panel click did not open the popup with Welcome open"
    report=""
    for _ in $(seq 1 100); do report="$(ts PopupObserverReport)"; [[ "$report" == *first_xform=* && "$report" != *"first_xform=none"* ]] && break; sleep 0.05; done
    first_xform="$(sed -n 's/.*first_xform=\([^ ]*\).*/\1/p' <<<"$report")"
    IFS=, read -r f_op _ _ f_ty _ <<<"$first_xform"
    # ef93330 (a): an already shown Welcome must not take the popup's stock-effect skip.
    (( f_op < 128 && f_ty < 0 )) || fail "with Welcome open the panel opening is not the drop-in ($first_xform)"
    toggle
    wait_no_popup || fail "TogglePopup did not hide the popup opened from the panel"
    ts PanelMenuActivate 3 >/dev/null
    # ef93330 (b): the raise of Welcome must leave the watcher armed for the new Preferences.
    apps=""
    for _ in $(seq 1 100); do apps="$(ts WindowApps | sed 's/\\n/\n/g')"; grep -q "Preferences|.*|focus=true|" <<<"$apps" && break; sleep 0.05; done
    grep -q "Preferences|.*|focus=true|" <<<"$apps" || fail "Preferences opened with Welcome open did not take the focus: $apps"
    grep -q "Welcome to Coppy|" <<<"$apps" || fail "precondition: Welcome closed before Preferences opened: $apps"
    echo "    drop-in first frame $first_xform; Preferences focused with Welcome open"
    stop_app
fi
gsettings reset io.github.smlblr.Coppy welcome-shown
rm -f "$XDG_DATA_HOME/applications/io.github.smlblr.Coppy.desktop"

echo "=== Display tests (TASK-2.3.2..2.3.6) ==="
# A pointer left over the new window selects the row under it (hover selection, §5.10).
ts WarpPointer 1 1 >/dev/null
"$TEST_BIN" --ignored popup_ui --test-threads=1 --nocapture

echo "=== Criterion 8 (TASK-2.3.4): the preview opens right and left through the real extension ==="
# Long enough that the opening width is read before the preview widens the popup.
gsettings set io.github.smlblr.Coppy preview-delay 800
gsettings set io.github.smlblr.Coppy open-preview-automatically true
gsettings set io.github.smlblr.Coppy popup-position cursor
start_app

slide_case() {
    local pointer_x="$1" expect="$2"
    ts WarpPointer "$pointer_x" 300 >/dev/null
    sleep 0.2
    toggle
    local r; r="$(wait_rect)" || fail "popup did not open at x=$pointer_x"
    # 48 shows the popup before the extension's placement lands (C-069): the opening x is the settled one,
    # read well inside the 800 ms preview delay.
    [[ "${COPPY_SHELL_MAJOR:-50}" -ge 50 ]] || { sleep 0.4; r="$(popup_rect)"; }
    # The first rect can be Mutter's own (the screen's centre) a read before the extension's placement lands
    # (seen once in five runs, 2026-11-02): the opening x is the one two reads agree on.
    local again
    for _ in $(seq 1 20); do sleep 0.05; again="$(popup_rect)"; [[ "$again" == "$r" ]] && break; r="$again"; done
    IFS=, read -r bx by bw bh <<<"$r"
    (( bw >= 440 && bw <= 460 )) || fail "opening width $bw, expected the 450 list width"
    local target=$((bw + 411)) ax="" aw=""
    for _ in $(seq 1 100); do
        r="$(popup_rect)"; IFS=, read -r ax ay aw ah <<<"$r"
        [[ "$aw" -eq "$target" ]] && break; sleep 0.05
    done
    [[ "$aw" -eq "$target" ]] || fail "preview did not widen the popup to $target (got $aw)"
    if [[ "$expect" == right ]]; then
        (( ax == bx )) || fail "right: x moved from $bx to $ax"
    else
        (( ax == bx - 411 )) || fail "left: x $ax, expected $((bx - 411))"
        (( ax + aw == bx + bw )) || fail "left: the list's right edge moved"
    fi
    toggle
    wait_no_popup || fail "popup did not hide"
    toggle
    r="$(wait_rect)" || fail "popup did not reopen"
    (( "$(cut -d, -f3 <<<"$r")" == bw )) || fail "reopened width $(cut -d, -f3 <<<"$r"), expected $bw"
    toggle
    wait_no_popup || fail "popup did not hide after reopening"
}
gdbus call --session --dest "$TS_DEST" --object-path "$TS_PATH" --method "$TS_IFACE.SetText" "text/plain" "Hello Slide Preview" >/dev/null
sleep 1
slide_case 100 right
slide_case 2500 left

# A drag across the preview's text selects it: it must not move the window or close the popup
# (user report 2026-10-31: the window shut at the first drag).
drag_case() {
    local label="$1" text="$2"
    gdbus call --session --dest "$TS_DEST" --object-path "$TS_PATH" --method "$TS_IFACE.SetText" "text/plain" "$text" >/dev/null
    sleep 1
    ts WarpPointer 100 300 >/dev/null
    sleep 0.2
    toggle
    local r; r="$(wait_rect)" || fail "$label: popup did not open"
    # GTK 4.18 keeps the popup's surface across a hide, so the first rect can still be the previous
    # opening's widened one: the opening width is the list width it settles at (TASK-4.3.3).
    for _ in $(seq 1 40); do
        IFS=, read -r bx by bw bh <<<"$r"
        (( bw >= 440 && bw <= 470 )) && break
        [[ "${COPPY_SHELL_MAJOR:-50}" -ge 50 ]] && break
        sleep 0.05
        r="$(popup_rect)"
    done
    local ax="" aw=""
    for _ in $(seq 1 100); do
        r="$(popup_rect)"; IFS=, read -r ax ay aw ah <<<"$r"
        [[ "$aw" -eq $((bw + 411)) ]] && break; sleep 0.05
    done
    [[ "$aw" -eq $((bw + 411)) ]] || fail "$label: the preview did not open (width $aw)"
    sleep 0.5
    ts DragAt $((ax + bw + 90)) $((ay + 160)) 160 20 >/dev/null
    sleep 0.5
    local shots; shots="$COPPY_EVIDENCE_ROOT/$(date +%F)_TASK-3.3.1-R5"
    mkdir -p "$shots"
    ts Screenshot "$(realpath "$shots")/preview-drag-${label// /-}.png" >/dev/null
    local after; after="$(popup_rect)"
    [[ -n "$after" ]] || fail "$label: a drag across the preview closed the popup"
    [[ "$after" == "$ax,$ay,$aw,$ah" ]] || fail "$label: a drag across the preview moved or resized the popup ($ax,$ay,$aw,$ah -> $after)"
    toggle
    wait_no_popup || fail "$label: popup did not hide"
}
short_text="$(printf 'line %s of a short note\n' $(seq 1 12))"
long_text="$(printf 'line %s of a long note that goes on and on and on and on and on and on\n' $(seq 1 40))"
drag_case "short text" "$short_text"
drag_case "long text" "$long_text"

# A double click on the popup's background left it maximized: GTK sends a titlebar double click to
# Mutter, so this goes through the compositor (user report 2026-11-23).
ts WarpPointer 100 300 >/dev/null
sleep 0.2
toggle
r="$(wait_rect)" || fail "double click: popup did not open"
sleep 1
r="$(popup_rect)"
IFS=, read -r dx dy dw dh <<<"$r"
ts DoubleClickAt $((dx + 20)) $((dy + 10)) >/dev/null
sleep 0.8
after="$(popup_rect)"
[[ "$after" == "$r" ]] || fail "double click on the popup's background changed it ($r -> $after)"
echo "  double click on the background: OK ($r)"

# A drag on the background moves the popup and leaves it open (MC-81, user report 2026-11-24).
ts DragAt $((dx + 20)) $((dy + 10)) 150 60 >/dev/null
sleep 0.8
moved="$(popup_rect)"
[[ -n "$moved" ]] || fail "background drag: the popup closed"
IFS=, read -r mx my mw mh <<<"$moved"
(( mx > dx && my > dy )) || fail "background drag: the popup did not move ($r -> $moved)"
echo "  background drag: OK ($r -> $moved)"

# The preview was open through that drag: last-position reopens the list where it was left, not
# the centre of list and pane together (C-089).
(( mw > 700 )) || fail "background drag: expected the preview open (width $mw)"
list_cx=$(( mx + (mw - 411) / 2 ))
toggle
wait_no_popup || fail "last-position after a drag: popup did not hide"
gsettings set io.github.smlblr.Coppy popup-position last-position
toggle
IFS=, read -r lx ly lw _ <<<"$(wait_rect)" || fail "last-position after a drag: popup did not reopen"
reopened_cx=$(( lx + lw / 2 ))
(( lw < 700 )) || fail "last-position after a drag: the first rect already has the preview ($lw)"
(( reopened_cx >= list_cx - 2 && reopened_cx <= list_cx + 2 )) \
    || fail "last-position after a drag: the list reopened centred at $reopened_cx, it was left at $list_cx"
echo "  last-position after a drag with the preview open: OK (list centre $list_cx)"
gsettings reset io.github.smlblr.Coppy popup-position
toggle
wait_no_popup || fail "background drag: popup did not hide"
stop_app

echo "=== Screen lock (2026-10-21): the extension's disable/enable leaves one live subscription ==="
# A lock disables and re-enables the extension under the same shell connection; every re-enable used
# to add a shortcut stream, so one press opened the popup and the extra events cycled it (user report).
count_log() { grep -c "$1" "$APP_LOG" || true; }
start_app
for cycle in 1 2; do
    oks="$(count_log 'bridge state: Ok')"
    missing="$(count_log 'bridge state: Missing')"
    gnome-extensions disable coppy@smlblr.github.io
    for _ in $(seq 1 100); do [[ "$(count_log 'bridge state: Missing')" -gt "$missing" ]] && break; sleep 0.05; done
    [[ "$(count_log 'bridge state: Missing')" -gt "$missing" ]] || fail "lock cycle $cycle: the app never saw the bridge go"
    gnome-extensions enable coppy@smlblr.github.io
    for _ in $(seq 1 100); do [[ "$(count_log 'bridge state: Ok')" -gt "$oks" ]] && break; sleep 0.05; done
    [[ "$(count_log 'bridge state: Ok')" -gt "$oks" ]] || fail "lock cycle $cycle: the bridge never came back"
done
before="$(count_log 'shortcut event received')"
ts TriggerShortcut >/dev/null
wait_rect >/dev/null || fail "after two lock cycles the popup did not open"
sleep 0.5
after="$(count_log 'shortcut event received')"
[[ $((after - before)) -eq 1 ]] || fail "one shortcut press reached the app $((after - before)) times after two lock cycles"
toggle
wait_no_popup || fail "the popup did not close"
# Searching, pasting and the bridge changes above must not have started the pool either.
! grep -qx 'blocking-[0-9]*' /proc/"$APP_PID"/task/*/comm || fail "a blocking-N pool thread started during the run"
stop_app

echo "=== All check-popup tests passed ==="
INNER_EOF

chmod +x "$TMP_RUNNER"
"$SCRIPT_DIR/headless-shell.sh" --no-desktop-entry --extension "coppy-test-source@smlblr.github.io" -- "$TMP_RUNNER" "$TEST_BIN" "$APP_BIN" "$SCHEMA_DIR" "$TMP_DATA_DIR" "$REPO_ROOT/tests/support/popup-client.js" "$REPO_ROOT/crates/app/data/io.github.smlblr.Coppy.desktop"
