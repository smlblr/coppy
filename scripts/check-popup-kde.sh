#!/usr/bin/env bash
# The popup on KDE (TASK-5.2.2) in headless KWin of a target, with a panel, real keys and a real pointer: each
# §5.9 rule places the layer surface before its first frame, it takes the focus without a click and gives it
# back, opens centred without a press, and a drag and a resize are kept.
#   COPPY_TARGET=debian-13|ubuntu-26.04 COPPY_DESKTOP=kde scripts/check-popup-kde.sh
# COPPY_TEST_GPU=1 adds the frames (KWin needs a GPU for screenshots), COPPY_FSP=0..4 the focus-stealing level
# (KWin's default is 1, Low). `check-popup-kde.sh banners` only takes the frames of §15 items 23, 24 and 26 and
# of Welcome's first start, to be read by eye; it needs COPPY_TEST_GPU=1. `check-popup-kde.sh shortcut` holds
# the keys: cycling, rebinding and a key another action has (TASK-5.2.3). `panes`: the preview, the dialogs and the
# context menu (TASK-5.2.4). `envelope`: SCR-01 and SCR-02 at 1366x768, text 1.0 and 1.5, light and dark, to be
# read by eye; it needs COPPY_TEST_GPU=1. `shadow`, `shadow-2x`: the shadow over a white window, from the pixels
# (TASK-5.3.5); they need COPPY_TEST_GPU=1.
set -euo pipefail
if [[ "${1:-}" != --inner ]]; then
    [[ "${COPPY_DESKTOP:-gnome}" == kde ]] || { echo "KDE only: check-popup-kde.sh — run with COPPY_DESKTOP=kde COPPY_TARGET=<t>"; exit 0; }
    source "$(dirname "$(realpath "${BASH_SOURCE[0]}")")/target-exec.sh"
    [[ -n "${COPPY_TARGET:-}" ]] || { echo "check-popup-kde.sh: needs COPPY_TARGET=debian-13|ubuntu-26.04: this machine has no KWin" >&2; exit 2; }
    # The container's clock is UTC; the folder is named by this machine's day.
    export COPPY_CHECK_DATE="${COPPY_CHECK_DATE:-$(date +%F)}"
    coppy_reexec_in_target "$(realpath "$0")" "$@"

    REPO_ROOT="$(cd "$(dirname "$0")/.." && pwd)"
    TARGET_DIR="$("$REPO_ROOT/scripts/target-dir.sh")"
    (
        cd "$REPO_ROOT"
        cargo build -p coppy --bin coppy
        cargo build -p coppy-core --example coppy-fixture
        for crate in kde-window kde-input; do
            cargo build --manifest-path "tests/support/$crate/Cargo.toml" --target-dir "$TARGET_DIR"
        done
        [[ "${1:-}" != banners ]] || cargo build --no-default-features -p coppy --bin coppy --target-dir "$TARGET_DIR/no-kde"
    )
    [[ "${1:-}" != envelope ]] || export COPPY_KWIN_SIZE=1366x768
    [[ "${1:-}" != shadow-2x ]] || export COPPY_KWIN_SIZE=3840x2160
    exec "$REPO_ROOT/scripts/headless-kwin.sh" --target "$COPPY_TARGET" ${COPPY_KWIN_LOG:+--log "$COPPY_KWIN_LOG"} -- \
        env CHECK_TARGET_DIR="$TARGET_DIR" CHECK_REPO="$REPO_ROOT" bash "$(realpath "$0")" --inner "${1:-rules}"
fi

BIN="$CHECK_TARGET_DIR/debug"
KDE_INPUT="$BIN/kde-input"
# passed <section> <frame checks>: the last line, which names what a run without a GPU left out (R-5.2-5).
passed() {
    echo "check-popup-kde${1:+ $1}: all passed${FRAMES:-"; SKIPPED without COPPY_TEST_GPU=1: $2"}" | sed "s#all passed/.*#all passed, frames in $FRAMES#"
}
source "$CHECK_REPO/tests/support/kde-input.sh"
GSETTINGS_SCHEMA_DIR="$(dirname "$(find -L "$CHECK_TARGET_DIR" -path '*coppy-*/out/schemas/gschemas.compiled' | head -1)")"
export GSETTINGS_SCHEMA_DIR
# A file both gsettings and the app read: the 26.04 image has no dconf.
export GSETTINGS_BACKEND=keyfile
TMP="$(mktemp -d -t coppy-popup-kde.XXXXXX)"
LOG="$TMP/app.log"
WATCH="$TMP/watch"
FIRST="$TMP/first"
PANEL=40
# The popup's title label: a background that moves it, clear of the resize corners.
GRAB_X=20 GRAB_Y=10
FRAMES=""
if [[ -n "${COPPY_TEST_GPU:-}" ]]; then
    FRAMES="$COPPY_EVIDENCE_ROOT/${COPPY_CHECK_DATE}_Phase-5.2/popup-$COPPY_TARGET"
    [[ "$2" != shadow* ]] || FRAMES="$COPPY_EVIDENCE_ROOT/${COPPY_CHECK_DATE}_TASK-5.3.5/$COPPY_TARGET"
    mkdir -p "$FRAMES"
fi
APP_PID=""
PIDS=()
cleanup() {
    kill ${APP_PID:+"$APP_PID"} ${PIDS[@]+"${PIDS[@]}"} 2>/dev/null
    rm -rf "$TMP"
}
trap cleanup EXIT
fail() {
    echo "Failed: $1" >&2
    { echo "--- app"; tail -n 25 "$LOG"; echo "--- geometry"; tail -n 12 "$WATCH"; } >&2
    exit 1
}
# until_ok <what> <command...>: the command succeeds within 5 s.
until_ok() {
    local what="$1" _
    shift
    for _ in $(seq 1 100); do
        "$@" && return 0
        sleep 0.05
    done
    fail "$what"
}
input() { "$KDE_INPUT" do "$@"; }
setting() { gsettings get io.github.smlblr.Coppy "$1"; }
set_to() { gsettings set io.github.smlblr.Coppy "$1" "$2"; }
logged() { [[ "$(grep -Fc -- "$1" "$LOG")" -ge "${2:-1}" ]]; }
near() { local d=$(($1 - $2)); ((d >= -1 && d <= 1)); }

# The popup's events since the last `mark`, as KWin told them.
MARK=0
mark() { MARK="$(wc -l <"$WATCH")"; }
events() { tail -n "+$((MARK + 1))" "$WATCH" | jq -c "select(.app == \"coppy\" and .layer == 3 and (.event | IN($1)))"; }
popup_shown() { [[ -n "$(events '"added"')" ]]; }
popup_gone() { [[ -n "$(events '"removed"')" ]]; }
active_is() { [[ "$(jq -r 'select(.event == "active") | .app' "$WATCH" | tail -n 1)" == "$1" ]]; }
# frame_of first|last: "x y width height".
frame_of() { events '"added","moved"' | jq -rs "$1.frame | map(round) | join(\" \")"; }
# Until the geometry has been still for 0.3 s.
settle() {
    local before after
    before="$(wc -l <"$WATCH")"
    while sleep 0.3; do
        after="$(wc -l <"$WATCH")"
        [[ "$after" == "$before" ]] && return 0
        before="$after"
    done
}
press() {
    mark
    input move "$1" "$2" press alt key v release alt
    until_ok "no popup after Alt+V" popup_shown
    until_ok "the popup did not take the focus" active_is coppy
    settle
}
close() {
    input key escape
    until_ok "Escape did not close the popup" popup_gone
    until_ok "the previous window did not get the focus back" active_is org.example.First
}
# As a 250 Hz mouse moves: several motions a frame (C-108).
drag() {
    local x="$1" y="$2" dx="$3" dy="$4" step
    local -a path=(move "$x" "$y" sleep 100 down left sleep 50)
    for step in $(seq 1 60); do path+=(move $((x + dx * step / 60)) $((y + dy * step / 60)) sleep 4); done
    input "${path[@]}" sleep 200 up left sleep 200
    settle
}
start_app() {
    env XDG_DATA_HOME="$TMP/data" COPPY_KWIN_SCRIPT="$CHECK_REPO/packaging/kwin/coppy.js" RUST_LOG=info,coppy=debug "$@" \
        "$BIN/coppy" >"$LOG" 2>&1 &
    APP_PID=$!
}
stop_app() {
    kill -TERM "$APP_PID"
    wait "$APP_PID" 2>/dev/null || true
    APP_PID=""
}

if [[ -n "${COPPY_FSP:-}" ]]; then
    printf '[Windows]\nFocusStealingPreventionLevel=%s\n' "$COPPY_FSP" >>"$XDG_CONFIG_HOME/kwinrc"
    gdbus call --session --dest org.kde.KWin --object-path /KWin --method org.kde.KWin.reconfigure >/dev/null
fi
"$BIN/examples/coppy-fixture" --dir "$TMP/data/coppy" --items 40 --pins "$([[ "$2" == shortcut ]] && echo 0 || echo 2)" >/dev/null
set_to welcome-shown true
set_to open-preview-automatically false
kde_input_allow
[[ "$2" != shadow-2x ]] || "$KDE_INPUT" scale 2
# A seat whose only keyboard and mouse leave with each `input` is no desktop's: GDK 4.18 crashes when they go
# while a menu is open (C-109).
"$KDE_INPUT" do sleep 1200000 &
PIDS+=($!)
touch "$WATCH"
kde_watch "$WATCH"
PIDS+=("$WATCH_PID")
"$BIN/kde-window" --panel "$PANEL" >/dev/null 2>&1 &
PIDS+=($!)
"$BIN/kde-window" org.example.First 700 400 >"$FIRST" 2>/dev/null &
PIDS+=($!)
until_ok "the test window never became active" active_is org.example.First
read -r wx wy ww wh <<<"$(jq -rs 'map(select(.app == "org.example.First" and .frame)) | last.frame | map(round) | join(" ")' "$WATCH")"

load_holder() {
    local kwin=(gdbus call --session --dest org.kde.KWin --object-path /Scripting --method)
    "${kwin[@]}" org.kde.kwin.Scripting.loadScript "$CHECK_REPO/tests/support/kde-holder.js" coppy-holder >/dev/null
    "${kwin[@]}" org.kde.kwin.Scripting.start >/dev/null
}

if [[ "$2" == banners ]]; then
    [[ -n "$FRAMES" ]] || fail "the frames need COPPY_TEST_GPU=1"
    # banner <name> <what the log says first> [VAR=value...]
    banner() {
        local name="$1" line="$2"
        shift 2
        start_app "$@"
        until_ok "$name: the log never said '$line'" logged "$line"
        # Past the settle that hides a short loss (C-085).
        sleep 4
        "$BIN/coppy" >/dev/null 2>&1
        sleep 1.5
        "$KDE_INPUT" shot "$FRAMES/$name.png"
        stop_app
        echo "$name: $FRAMES/$name.png"
    }
    banner banner-24-no-script "kwin script: not running" COPPY_KWIN_SCRIPT=/nonexistent/coppy.js
    banner banner-26-no-clipboard "kde capture: lost" COPPY_TEST_NO_DATA_CONTROL=1
    set_to welcome-shown false
    start_app
    until_ok "the script never ran" logged "kwin script: running"
    sleep 2
    "$KDE_INPUT" shot "$FRAMES/welcome-first-start.png"
    stop_app
    echo "welcome: $FRAMES/welcome-first-start.png"
    set_to welcome-shown true
    BIN="$CHECK_TARGET_DIR/no-kde/debug"
    banner banner-23-no-backend "desktop:"
    exit 0
fi

if [[ "$2" == shortcut ]]; then
    # OTHER is Ctrl+Alt+Meta+F9, which Plasma gives nobody.
    ALT_V=134217814 ALT_SHIFT_V=167772246 ALT_EXCLAM=134217761 OTHER=486539320
    accel() { gdbus call --session --dest org.kde.kglobalaccel --object-path /kglobalaccel --method "org.kde.KGlobalAccel.$@"; }
    COPPY_ID="['kwin','coppy-popup','KWin','Coppy: Open the popup']"
    HOLDER_ID="['kwin','coppy-check-holder','KWin','Check holder']"
    # keys <id>: the keys an action holds, 0 left out.
    keys() { accel shortcut "$1" | grep -oE '[0-9]+' | grep -vx 0 | sort -n | paste -sd' ' || true; }
    holds() { [[ "$(keys "$1")" == "$2" ]]; }
    give() { accel setShortcut "$1" "$2" 6 >/dev/null; }
    named() { until_ok "$1: the holder was not named" logged "is held by “Check holder (KWin)”" "$2"; }
    # Held keys, then the last one; both released.
    chord() {
        local key="${*: -1}" name
        local -a held=("${@:1:$#-1}") words=()
        for name in "${held[@]}"; do words+=(press "$name"); done
        words+=(sleep 60 key "$key" sleep 60)
        for name in "${held[@]}"; do words+=(release "$name"); done
        input "${words[@]}"
    }
    opens() {
        mark
        chord "$@"
        until_ok "$* did not open the popup" popup_shown
        until_ok "$*: the popup did not take the focus" active_is coppy
        settle
        input key escape
        until_ok "Escape did not close the popup" popup_gone
        sleep 0.3
    }
    opens_nothing() {
        mark
        chord "$@"
        sleep 0.8
        popup_shown && fail "$* still opens the popup"
        return 0
    }
    tabs() { local _; for _ in $(seq 1 "$1"); do input key tab sleep 60; done; }
    picture() { [[ -z "$FRAMES" ]] || { sleep 0.5; "$KDE_INPUT" shot "$FRAMES/$1.png"; }; }
    start_with_welcome() {
        set_to welcome-shown false
        start_app
        until_ok "the script never ran" logged "kwin script: running"
        until_ok "Welcome did not take the focus" active_is io.github.smlblr.Coppy
        sleep 0.5
    }
    preferences() {
        mark
        "$BIN/coppy" >/dev/null 2>&1
        until_ok "no popup" popup_shown
        until_ok "the popup did not take the focus" active_is coppy
        settle
        input press ctrl key comma release ctrl
        until_ok "Preferences did not take the focus" active_is io.github.smlblr.Coppy
        sleep 0.7
    }
    # Tab stops in Preferences: the recorder is the 2nd, the offer's buttons the 10th and the 12th (Welcome: 2, 4, 6).
    record() {
        tabs 2
        input key return sleep 200
        chord "$@"
        sleep 0.3
    }

    # The holder had Alt+V before Coppy's script ever registered.
    load_holder
    until_ok "the other action did not register" holds "$HOLDER_ID" "$ALT_V"
    give "$HOLDER_ID" "[$ALT_V,$OTHER]"
    holds "$HOLDER_ID" "$ALT_V $OTHER" || fail "the other action holds '$(keys "$HOLDER_ID")'"
    start_with_welcome
    named Welcome 1
    holds "$COPPY_ID" "" || fail "Coppy has $(keys "$COPPY_ID") although another action holds Alt+V"
    opens_nothing alt v
    picture welcome-shortcut-taken
    tabs 4
    input key space
    until_ok "Welcome: Use Alt+Shift+V wrote nothing" holds "$COPPY_ID" "$ALT_SHIFT_V"
    holds "$HOLDER_ID" "$ALT_V $OTHER" || fail "Use Alt+Shift+V touched the holder: $(keys "$HOLDER_ID")"
    picture welcome-rebound
    input key escape sleep 300
    opens alt shift v
    opens_nothing alt v
    echo "Welcome: the earlier holder is named, Use Alt+Shift+V leaves it alone"

    preferences
    before="$(grep -Fc "is held by" "$LOG")"
    record alt v
    named Preferences $((before + 1))
    holds "$COPPY_ID" "$ALT_SHIFT_V" || fail "a refused recording left Coppy with '$(keys "$COPPY_ID")'"
    picture preferences-shortcut-taken
    tabs 10
    input key space
    until_ok "Preferences: Take did not give Coppy Alt+V" holds "$COPPY_ID" "$ALT_V"
    holds "$HOLDER_ID" "$OTHER" || fail "Take left the holder with '$(keys "$HOLDER_ID")'"
    picture preferences-taken-over
    input key escape sleep 300
    opens alt v
    echo "Preferences: recording a held key names the holder, Take clears that key only"

    preferences
    record alt shift v
    until_ok "a recording was not written" holds "$COPPY_ID" "$ALT_SHIFT_V"
    picture preferences-rebound
    input key escape sleep 300
    opens alt shift v
    opens_nothing alt v
    stop_app
    set_to welcome-shown true
    start_app
    until_ok "the script never ran" logged "kwin script: running"
    opens alt shift v
    opens_nothing alt v
    echo "rebinding: Alt+Shift+V opens, Alt+V does not, also after an app restart"
    preferences
    record alt shift 1
    until_ok "Alt+Shift+1 was stored as '$(keys "$COPPY_ID")'" holds "$COPPY_ID" "$ALT_EXCLAM"
    input key escape sleep 300
    opens alt shift 1
    stop_app

    give "$COPPY_ID" "[0]"
    give "$HOLDER_ID" "[$ALT_V,$OTHER]"
    holds "$HOLDER_ID" "$ALT_V $OTHER" || fail "the other action holds '$(keys "$HOLDER_ID")'"
    start_with_welcome
    named Welcome 1
    tabs 6
    input key space
    until_ok "Welcome: Take did not give Coppy Alt+V" holds "$COPPY_ID" "$ALT_V"
    holds "$HOLDER_ID" "$OTHER" || fail "Welcome: Take left the holder with '$(keys "$HOLDER_ID")'"
    stop_app
    give "$COPPY_ID" "[0]"
    give "$HOLDER_ID" "[$ALT_V,$OTHER]"
    holds "$HOLDER_ID" "$ALT_V $OTHER" || fail "the other action holds '$(keys "$HOLDER_ID")'"
    set_to welcome-shown true
    start_app
    until_ok "the script never ran" logged "kwin script: running"
    preferences
    named Preferences 1
    tabs 10
    input key space
    until_ok "Preferences: Use Alt+Shift+V wrote nothing" holds "$COPPY_ID" "$ALT_SHIFT_V"
    input key escape sleep 300
    give "$HOLDER_ID" "[$OTHER]"
    give "$COPPY_ID" "[$ALT_V]"
    echo "the other button works in Welcome and in Preferences as well"

    second="$("$BIN/coppy" get 2)"
    mark
    # One process holds Alt: KWin lets go of a fake device's keys when its client leaves.
    input press alt key v sleep 1000 key v sleep 2500 release alt &
    HOLD_PID=$!
    until_ok "no popup after Alt+V" popup_shown
    sleep 1.4
    picture cycle-second-row
    popup_gone && fail "a second V with Alt held closed the popup"
    wait "$HOLD_PID"
    until_ok "releasing Alt did not select" popup_gone
    sleep 0.3
    [[ "$(timeout 3 wl-paste -n)" == "$second" ]] || fail "the clipboard holds '$(timeout 3 wl-paste -n)', not the second row '$second'"
    for _ in 1 2 3; do
        mark
        # Alt is up before the popup can have the keyboard.
        input press alt key v release alt
        until_ok "no popup after Alt+V" popup_shown
        until_ok "the popup did not take the focus" active_is coppy
        settle
        popup_gone && fail "releasing Alt after one press closed the popup"
        input press alt key v release alt
        until_ok "the next Alt+V did not close the popup" popup_gone
        sleep 0.3
    done
    echo "cycling: Alt held and a second V, then the release, put the second row on the clipboard; a single press toggles"
    passed shortcut "the pictures of Welcome, Preferences and the cycled row"
    exit 0
fi

if [[ "$2" == panes ]]; then
    picture() { [[ -z "$FRAMES" ]] || { sleep 0.5; "$KDE_INPUT" shot "$FRAMES/$1.png"; }; }
    last() { read -r x y w h <<<"$(frame_of last 2>/dev/null)"; }
    wide() { last; ((w > lw + 300)); }
    narrow() { last; near "$w" "$lw"; }
    toggle_preview() { input press ctrl key space release ctrl; }
    # The list's outer edge, whichever side the pane is on.
    list_edge() { [[ "$side" == right ]] && echo "$x" || echo $((x + w)); }
    # KWin tells one commit as a size and then a position, in the same millisecond: the last one counts.
    still() {
        events '"moved"' | jq -es "[., .[1:]] | transpose | map(select(.[1] == null or .[1].at - .[0].at > 2) | .[0].frame)
            | all((.[0] + (if \"$side\" == \"left\" then .[2] else 0 end) - $edge) | fabs <= 1)" >/dev/null
    }
    # KWin sometimes draws the new size before the new place; two commits of ours would fail every time (C-110).
    torn() {
        ((TORN += 1))
        ((TORN <= 2)) || fail "$1"
        echo "again: $1"
        [[ -z "$shots" ]] || wait "$shots" || true
        close
    }
    TORN=0
    # preview <right|left> <pointer x>: opens beside the list, drags the divider, closes.
    preview() {
        local side="$1" shots="" pane width saved by=60 edge divider room grown shot result strays seen=0
        set_to preview-width 400
        press "$2" 200
        # Off the rows: the pointer selects what it is over.
        input move 20 1000 sleep 300
        last
        lx=$x ly=$y lw=$w
        edge="$(list_edge)"
        if [[ -n "$FRAMES" ]]; then
            mkdir -p "$TMP/$side"
            "$KDE_INPUT" shot "$TMP/$side/before.png"
            "$KDE_INPUT" shots "$TMP/$side" 25 >"$TMP/$side/times" &
            shots=$!
            sleep 0.2
        fi
        mark
        toggle_preview
        until_ok "$side: the window did not grow for the preview" wide
        settle
        last
        near "$(list_edge)" "$edge" || fail "$side: the list's edge went from $edge to $(list_edge)"
        ((x >= 0 && y >= PANEL && x + w <= 1920 && y + h <= 1080)) || fail "$side: $x,$y ${w}x$h leaves the work area"
        still || { torn "$side: the list's edge moved while the preview opened"; preview "$@"; return; }
        if [[ -n "$shots" ]]; then
            wait "$shots" || fail "$side: no screenshots"
            "$KDE_INPUT" shot "$FRAMES/preview-$side.png"
            [[ "$side" == right ]] && pane=$((lx + lw - 6)) || pane=$x
            for shot in "$TMP/$side"/[0-9]*.png; do
                result="$("$KDE_INPUT" strays "$TMP/$side/before.png" "$FRAMES/preview-$side.png" "$shot" "$pane" "$y" $((w - lw + 6)) "$h" 0 0 1 1)"
                strays="${result#strays=}"
                # The caret and the toggle button change too; a list that moved is tens of thousands.
                ((${strays%% *} < 1000)) || { shots=""; torn "$side: $(basename "$shot") shows the list somewhere else: $result"; preview "$@"; return; }
                [[ "$result" != *shown=true ]] || seen=1
            done
            ((seen)) || fail "$side: no captured frame shows the preview"
        fi
        echo "preview $side: $lx,$ly $lw wide, then $x,$y ${w}x$h"

        width="$w" divider=$((x + lw))
        [[ "$side" == right ]] || by=-60 divider=$((x + w - lw))
        mark
        drag "$divider" $((y + h / 2)) "$by" 0
        last
        saved="$(setting preview-width)"
        # The pane stops at the work area's edge (C-108).
        grown=$((saved - 400))
        if [[ "$side" == right ]]; then room=$((1920 - lx - width)); else room=$((lx - width + lw)); fi
        near "$grown" $((room < 60 ? room : 60)) || fail "$side: preview-width is $saved after a drag by $by with $room px of room"
        { near "$w" $((width + grown)) && near "$(list_edge)" "$edge"; } || fail "$side: after the drag $x,$y ${w}x$h"
        still || { torn "$side: the list's edge moved while the divider was dragged"; preview "$@"; return; }
        picture "preview-$side-dragged"
        input move 20 1000 sleep 100
        toggle_preview
        until_ok "$side: the window did not narrow" narrow
        sleep 1
        settle
        last
        { near "$x" "$lx" && near "$y" "$ly" && near "$w" "$lw"; } || fail "$side: closed at $x,$y $w wide, was at $lx,$ly $lw"
        close
        echo "preview $side: a drag saved $saved, closing came back to $x,$y $w wide"
    }
    start_app
    until_ok "the script never ran" logged "kwin script: running"
    preview right 900
    preview right 1000
    preview left 1900

    # A click on the other window while <what> is open, and back.
    click_away() {
        mark
        input move $((wx + 15)) $((wy + wh - 15)) sleep 50 down left up left
        until_ok "$1: the other window did not take the focus" active_is org.example.First
        sleep 0.6
        popup_gone && fail "$1: a click on another window closed the popup"
        input move $((x + GRAB_X)) $((y + GRAB_Y)) sleep 50 down left up left
        until_ok "$1: a click did not give the popup the focus back" active_is coppy
        settle
    }
    stays_then_closes() {
        mark
        input key escape
        sleep 0.8
        popup_gone && fail "$1: Escape closed the popup"
        active_is coppy || fail "$1: the popup lost the focus"
        close
    }
    : >"$FIRST"
    first_text="$("$BIN/coppy" get 1)"
    press 1000 100
    input press alt key e release alt sleep 800
    last
    picture editor
    click_away editor
    stays_then_closes editor
    echo "editor: open over the popup, kept it through a click on another window; Escape closed the dialog only"
    press 1000 100
    input press ctrl press alt key backspace release alt release ctrl sleep 800
    last
    picture clear
    click_away clear
    stays_then_closes clear
    [[ "$("$BIN/coppy" get 1)" == "$first_text" ]] || fail "clear: Escape cleared the history"
    echo "clear: the same"
    grep -q text= "$FIRST" && fail "keys reached the window behind"

    # C-034: a dialog needs more width than the narrowest list has.
    set_to window-size "(200, 800)"
    press 1900 200
    last
    lw=$w
    input press alt key e release alt sleep 800
    last
    ((w >= 360 && x >= 0 && x + w <= 1920)) || fail "the editor over a $lw px popup: $x ${w} wide"
    picture editor-narrow
    input key escape sleep 800
    last
    { near "$w" "$lw" && ((x >= 0 && x + w <= 1920)); } || fail "after the editor the popup is at $x, $w wide, was $lw wide"
    close
    set_to window-size "(450, 800)"
    echo "editor over the narrowest popup: inside the work area, then $lw px again"

    menu_event() { tail -n "+$((MARK + 1))" "$WATCH" | jq -c "select(.app == \"coppy\" and .normal == false and .event == \"$1\")"; }
    menu_is() { [[ -n "$(menu_event "$1")" ]]; }
    # open_menu <name>: a right click in the preview's body; the menu is at the pointer.
    open_menu() {
        local mx my
        press 300 100
        toggle_preview
        until_ok "$1: no preview" wide
        settle
        last
        full=$h
        mark
        input move $((x + w - 200)) $((y + 120)) sleep 200 down right up right
        until_ok "$1: a right click opened no menu" menu_is added
        sleep 0.5
        read -r mx my <<<"$(menu_event added | jq -rs 'last.frame | map(round) | "\(.[0]) \(.[1])"')"
        ((mx - x - w + 200 >= -4 && mx - x - w + 200 <= 4 && my - y - 120 >= -4 && my - y - 120 <= 4)) ||
            fail "$1: the menu is at $mx,$my, the click was at $((x + w - 200)),$((y + 120))"
        popup_gone && fail "$1: opening the menu closed the popup"
        picture "$1"
    }
    menu() {
        open_menu "$1"
        input key escape
        until_ok "$1: Escape did not close the menu" menu_is removed
        sleep 0.6
        popup_gone && fail "$1: Escape closed the popup with its menu"
        # The keyboard is the popup's again (C-109).
        input type qzx
        until_ok "$1: typed text did not reach the search field after the menu" shorter
        input key escape sleep 300
        popup_gone || close
        until_ok "$1: the focus did not return" active_is org.example.First
        open_menu "$1"
        # KWin spends the first click outside on the menu, as for any application.
        input move $((wx + ww - 15)) $((wy + wh - 15)) sleep 50 down left up left
        until_ok "$1: a click elsewhere left the menu open" menu_is removed
        sleep 0.6
        popup_gone && fail "$1: the click that closed the menu closed the popup"
        input down left up left
        until_ok "$1: a click on another window left the popup open" popup_gone
        until_ok "$1: the window clicked on did not get the focus" active_is org.example.First
    }
    shorter() { local now; read -r _ _ _ now <<<"$(frame_of last 2>/dev/null)"; [[ -n "$now" ]] && ((now < full)); }
    lw=460
    menu menu-text
    # Select All, then Copy from a second menu: the text stays selected when the focus leaves the menu.
    wl-copy "all of it"
    sleep 1
    # Before the popup: where wl-clipboard maps a surface to reach the clipboard, it takes the focus.
    wl-copy --clear
    sleep 0.5
    open_menu menu-text
    input move $((x + w - 200 + 46)) $((y + 120 + 160)) sleep 200 down left up left
    until_ok "menu-text: Select All left the menu open" menu_is removed
    sleep 0.5
    mark
    input move $((x + w - 200)) $((y + 120)) sleep 200 down right up right
    until_ok "menu-text: no second menu" menu_is added
    sleep 0.5
    input move $((x + w - 200 + 46)) $((y + 120 + 54)) sleep 200 down left up left
    sleep 0.5
    [[ "$(wl-paste --no-newline 2>/dev/null)" == "all of it" ]] || fail "menu-text: Copy after Select All copied nothing"
    input key escape sleep 300
    popup_gone || close
    wl-copy --type image/png <"$CHECK_REPO/crates/core/tests/fixtures/ocr/coppy-42.png"
    sleep 1
    menu menu-image
    grep -q text= "$FIRST" && fail "keys reached the window behind"
    echo "menus: text and image, at the pointer; Select All and Copy work; Escape gives the keyboard back, a click elsewhere closes the menu, the next one the popup"
    passed panes "the frames while the preview opens, and the pictures of the preview, dialogs and menus"
    exit 0
fi

if [[ "$2" == envelope ]]; then
    [[ -n "$FRAMES" ]] || fail "the frames need COPPY_TEST_GPU=1"
    for text in 1.0 1.5; do
        # What kde-gtk-config writes; a schema in the image would win over it.
        mkdir -p "$XDG_CONFIG_HOME/gtk-4.0"
        printf '[Settings]\ngtk-xft-dpi=%s\n' "$(jq -n "96 * 1024 * $text")" >"$XDG_CONFIG_HOME/gtk-4.0/settings.ini"
        gsettings set org.gnome.desktop.interface text-scaling-factor "$text" 2>/dev/null || true
        for mode in light dark; do
            start_app ADW_DEBUG_COLOR_SCHEME="prefer-$mode"
            until_ok "the script never ran" logged "kwin script: running"
            press 1300 60
            input move 5 700 sleep 300
            for screen in scr-01 scr-02; do
                [[ "$screen" == scr-01 ]] || { input press ctrl key space release ctrl sleep 800; settle; }
                read -r x y w h <<<"$(frame_of last)"
                ((x >= 0 && y >= PANEL && x + w <= 1366 && y + h <= 768)) || fail "$screen $mode $text: $x,$y ${w}x$h leaves the work area"
                "$KDE_INPUT" shot "$FRAMES/1366x768-$screen-$mode-text-$text.png"
                echo "$screen $mode text $text: $x,$y ${w}x$h"
            done
            close
            stop_app
        done
    done
    echo "check-popup-kde envelope: all passed"
    exit 0
fi

if [[ "$2" == shadow || "$2" == shadow-2x ]]; then
    [[ -n "$FRAMES" ]] || fail "the frames need COPPY_TEST_GPU=1"
    SCALE=1
    [[ "$2" == shadow ]] || SCALE=2
    # Shorter than the white window, so that every edge has it behind.
    set_to window-size "(450, 400)"
    KDE_WINDOW_WHITE=1 "$BIN/kde-window" org.example.White 1700 900 >/dev/null 2>&1 &
    PIDS+=($!)
    until_ok "the white window never became active" active_is org.example.White
    sleep 1
    shade() { "$KDE_INPUT" shade "$TMP/before.png" "$1" $((x * SCALE)) $((y * SCALE)) $((w * SCALE)) $((h * SCALE)); }
    # has_shadow <name>: dark at each side's edge, fading to nothing by 20 px, and the corner outside the radius
    # shows the window under its shadow, not the popup or a black square. KWin scales the tiles, so at 2 the
    # first logical pixel is uneven.
    has_shadow() {
        local lines
        input move 5 1000 sleep 500
        read -r x y w h <<<"$(frame_of last)"
        "$KDE_INPUT" shot "$FRAMES/$2-$1.png"
        [[ "$(od -An -tu1 -j18 -N2 "$FRAMES/$2-$1.png" | awk '{ print $1 * 256 + $2 }')" == $((1920 * SCALE)) ]] || fail "the output is not at scale $SCALE"
        lines="$(shade "$FRAMES/$2-$1.png")"
        awk -v scale="$SCALE" '
            $1 == "corner" { if ($2 < 5 || $2 > 60) bad = 1; next }
            { sides++; if ($2 < 40 || $2 > 70) bad = 1
              for (i = 1 + 2 * scale; i <= NF; i++) if ($i > $(i - 1) + 1) bad = 1
              if ($(2 + 8 * scale) < 5) bad = 1
              for (i = 2 + 20 * scale; i <= NF; i++) if ($i > 1) bad = 1 }
            END { exit bad || sides != 4 }' <<<"$lines" || fail "$1: no shadow as GTK draws it around $x,$y ${w}x$h: $lines"
        echo "$1 at scale $SCALE: $(grep ^left <<<"$lines" | cut -d' ' -f2-$((21 * SCALE)))"
    }
    for mode in light dark; do
        start_app ADW_DEBUG_COLOR_SCHEME="prefer-$mode"
        until_ok "the script never ran" logged "kwin script: running"
        input move 700 300 sleep 600
        "$KDE_INPUT" shot "$TMP/before.png"
        press 700 300
        has_shadow "$mode" "$2"
        if [[ "$mode" == light ]]; then
            input press ctrl key space release ctrl sleep 800
            settle
            has_shadow "preview" "$2"
            ((w > 800)) || fail "the preview did not open: $w wide"
            input press ctrl key space release ctrl sleep 800
            settle
            drag $((x + 2)) $((y + h / 2)) -60 0
            has_shadow "resized" "$2"
            ((w > 500 && w < 800)) || fail "the left edge was not dragged: $w wide"
            input press alt key e release alt sleep 800
            settle
            has_shadow "dialog" "$2"
            input key escape sleep 500
        fi
        mark
        input key escape
        until_ok "Escape did not close the popup" popup_gone
        sleep 1
        "$KDE_INPUT" shot "$TMP/after.png"
        shade "$TMP/after.png" | grep -E " -?([2-9]|[1-9][0-9])" && fail "$mode: the closed popup left its shadow"
        grep -qi "libwayland\|has no shadow" "$LOG" && fail "the app's log warns about the shadow or the link order"
        stop_app
    done
    echo "check-popup-kde $2: all passed"
    exit 0
fi

open_centred() {
    local what="$1" x y w h
    mark
    "$BIN/coppy" >/dev/null 2>&1 || fail "$what: the second launch failed"
    until_ok "$what: no popup" popup_shown
    until_ok "$what: the popup did not take the focus" active_is coppy
    settle
    read -r x y w h <<<"$(frame_of last)"
    { near $((2 * x + w)) 1920 && near $((2 * y + h)) $((1080 + PANEL)); } ||
        fail "$what: $x,$y ${w}x$h is not the middle of the area under the panel"
    [[ -z "$FRAMES" ]] || "$KDE_INPUT" shot "$FRAMES/${what// /-}.png"
    close
    echo "$what: $x,$y ${w}x$h, in the middle of the free area"
}

start_app COPPY_KWIN_SCRIPT=/nonexistent/coppy.js
until_ok "the missing script was not noticed" logged "kwin script: not running"
open_centred "no script"
stop_app
start_app
until_ok "the script never ran" logged "kwin script: running"
open_centred "before any press"
grep -qi "libwayland" "$LOG" && fail "gtk4-layer-shell complains about its link order"

clamped() { local v=$1 min=$2 max=$3; ((v > max)) && v=$max; ((v < min)) && v=$min; echo "$v"; }
# rule <name> <pointer x> <pointer y>: EX and EY are the rule's formulas, over the popup's w and h.
rule() {
    local name="$1" px="$2" py="$3" x y w h fx fy fw fh ex ey shots=""
    if [[ -n "$FRAMES" ]]; then
        mkdir -p "$TMP/$name"
        # Past KWin's fade of the last popup.
        input move "$px" "$py" sleep 600
        "$KDE_INPUT" shot "$TMP/$name/before.png"
        "$KDE_INPUT" shots "$TMP/$name" 25 >"$TMP/$name/times" &
        shots=$!
    fi
    press "$px" "$py"
    read -r x y w h <<<"$(frame_of last)"
    ex="$(clamped $((EX)) 0 $((1920 - w)))"
    ey="$(clamped $((EY)) "$PANEL" $((1080 - h)))"
    { near "$x" "$ex" && near "$y" "$ey"; } || fail "$name: at $x,$y ${w}x$h, expected $ex,$ey"
    read -r fx fy fw fh <<<"$(frame_of first)"
    ((fx == x && fy == y)) || fail "$name: first at $fx,$fy ${fw}x$fh, then moved to $x,$y"
    if [[ -n "$shots" ]]; then
        wait "$shots" || fail "$name: no screenshots"
        "$KDE_INPUT" shot "$FRAMES/$name.png"
        local shot result strays seen=0
        for shot in "$TMP/$name"/[0-9]*.png; do
            result="$("$KDE_INPUT" strays "$TMP/$name/before.png" "$FRAMES/$name.png" "$shot" "$x" "$y" "$w" "$h" "$wx" "$wy" "$ww" "$wh")"
            # The window behind fades as it loses the focus, so it is left out.
            strays="${result#strays=}"
            # KWin leaves a few pixels of its own now and then; a popup drawn elsewhere is hundreds of thousands.
            ((${strays%% *} < 1000)) || { cp "$shot" "$FRAMES/$name-stray.png"; cp "$TMP/$name/before.png" "$FRAMES/$name-before.png"; fail "$name: $(basename "$shot") shows something outside the popup's place: $result"; }
            if [[ "$result" == *shown=true && "$seen" == 0 ]]; then
                seen=1
                cp "$shot" "$FRAMES/$name-first-frame.png"
            fi
        done
        ((seen)) || fail "$name: no captured frame shows the popup"
    fi
    close
    echo "$name from $px,$py: $x,$y ${w}x$h"
}
set_to popup-position cursor
EX='px + 16' EY='py + 16'
rule cursor 500 100
rule cursor-corner 1900 1060
rule cursor-panel 3 2
set_to popup-position panel-icon
rule panel-icon-without-anchor 300 120
set_to popup-position center
EX='(1920 - w) / 2' EY='PANEL + (1080 - PANEL - h) / 2'
rule center 200 200
set_to popup-position window
EX='wx + (ww - w) / 2' EY='wy + (wh - h) / 2'
rule window 200 200
set_to popup-position last-position
set_to window-position '(0.25, 0.1)'
EX='480 - w / 2' EY='PANEL + 104'
rule last-position 1500 700
set_to popup-position cursor

: >"$FIRST"
press 500 100
read -r _ _ _ full <<<"$(frame_of last)"
input type qzx
shorter() { local h; read -r _ _ _ h <<<"$(frame_of last)"; ((h < full)); }
until_ok "the typed text did not reach the search field" shorter
grep -q text= "$FIRST" && fail "typed text reached the window behind"
[[ -z "$FRAMES" ]] || "$KDE_INPUT" shot "$FRAMES/typed.png"
input key escape sleep 200
popup_gone || close
until_ok "the focus did not return" active_is org.example.First
input type ok
until_ok "the window behind did not get the keys back" grep -q "text=ok" "$FIRST"
echo "focus at level ${COPPY_FSP:-default}: typed text reached the search field, then the previous window"

press 500 100
read -r x y w h <<<"$(frame_of last)"
drag $((x + GRAB_X)) $((y + GRAB_Y)) 240 96
read -r mx my _ _ <<<"$(frame_of last)"
{ near "$mx" $((x + 240)) && near "$my" $((y + 96)); } || fail "a drag by 240,96 moved the popup from $x,$y to $mx,$my"
saved="$(setting window-position | tr '()' '[]')"
jq -ne "$saved as [\$x, \$y] | ((\$x - ($mx + $w / 2) / 1920) | fabs) < 0.002 and ((\$y - ($my - $PANEL) / (1080 - $PANEL)) | fabs) < 0.002" >/dev/null ||
    fail "window-position is $saved after a drag to $mx,$my"
close
set_to popup-position last-position
press 1500 900
read -r x y w h <<<"$(frame_of last)"
{ near "$x" "$mx" && near "$y" "$my"; } || fail "last-position opened at $x,$y, the drag ended at $mx,$my"
echo "drag: by 240,96 to $mx,$my; last-position opens there"

mark
drag $((x + 2)) $((y + h / 2)) -60 0
read -r rx ry rw rh <<<"$(frame_of last)"
{ near "$rx" $((x - 60)) && near "$rw" $((w + 60)) && near "$ry" "$y" && near "$rh" "$h"; } ||
    fail "the left edge by -60: from $x,$y ${w}x$h to $rx,$ry ${rw}x$rh"
# KWin tells one commit as a size and then a position, in the same millisecond: the last one counts.
events '"moved"' | jq -es "[., .[1:]] | transpose | map(select(.[1] == null or .[1].at - .[0].at > 2) | .[0].frame)
    | all((.[0] + .[2] - $((x + w))) | fabs <= 1)" >/dev/null ||
    fail "the right edge moved while the left one was dragged"
[[ "$(setting window-size)" == "($((w + 60 - 10)), 800)" ]] || fail "window-size is $(setting window-size)"
close
press 1500 900
read -r x y aw h <<<"$(frame_of last)"
near "$aw" $((w + 60)) || fail "the next opening is $aw wide, not $((w + 60))"
drag $((x + aw / 2)) $((y + h - 2)) 0 -150
read -r _ ry _ rh <<<"$(frame_of last)"
{ near "$ry" "$y" && near "$rh" $((h - 150)); } || fail "the bottom edge by -150: from $y+$h to $ry+$rh"
close
press 1500 900
read -r _ _ _ ah <<<"$(frame_of last)"
near "$ah" $((h - 150)) || fail "the next opening is $ah high, not $((h - 150))"
close

press 1500 400
read -r x y w h <<<"$(frame_of last)"
# The second drag begins while the first one's last frames are still on their way (R-5.2-4).
# Slow towards its end: the edge follows a few frames behind, and the second press has to land on it.
twice=(move $((x + 4)) $((y + h / 2)) sleep 100 down left sleep 50)
for step in $(seq 1 20); do twice+=(move $((x + 4 - step)) $((y + h / 2)) sleep 4); done
twice+=(sleep 100)
for step in $(seq 21 30); do twice+=(move $((x + 4 - step)) $((y + h / 2)) sleep 30); done
twice+=(up left sleep 5 down left sleep 10)
for step in $(seq 1 30); do twice+=(move $((x - 26 - step)) $((y + h / 2)) sleep 4); done
input "${twice[@]}" sleep 200 up left sleep 200
settle
read -r rx _ rw _ <<<"$(frame_of last)"
# The first drag's last step may be dropped; cancelled, the second one leaves the width at 30 more.
((rw >= w + 50 && rw <= w + 61)) && near $((rx + rw)) $((x + w)) || fail "two left-edge drags by -30 in a row: from $x, $w wide to $rx, $rw wide"
[[ "$(setting window-size)" == "($((rw - 10)),"* ]] || fail "window-size is $(setting window-size) after the second drag"
close
echo "a second drag right after the first: followed to its end and saved"
echo "resize: the left and bottom edges drag, window-size is $(setting window-size), the next opening uses it"

grep -Eq 'active window changed app_id="(coppy)?"' "$LOG" && fail "the script reported Coppy's own popup as a window"
passed "" "each rule's first frame, and that no frame shows the popup elsewhere"
