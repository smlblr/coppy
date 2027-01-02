#!/usr/bin/env bash
# Sourced by the KDE checks of Phase-5.3, outside and inside the session: the build, the app, real keys and
# what KWin and the windows report. Needs CHECK_TARGET_DIR and CHECK_REPO inside.

# kde_session <script> <section>: builds, then runs `<script> --inner <section>` in the target's headless KWin.
kde_session() {
    local script="$1" section="$2" repo target_dir crate
    repo="$(dirname "$(dirname "$script")")"
    target_dir="$("$repo/scripts/target-dir.sh")"
    (
        cd "$repo"
        cargo build -p coppy --bin coppy
        cargo build -p coppy-core --example read_history
        for crate in kde-window kde-input kde-source; do
            cargo build --manifest-path "tests/support/$crate/Cargo.toml" --target-dir "$target_dir"
        done
    )
    exec "$repo/scripts/headless-kwin.sh" --target "$COPPY_TARGET" ${COPPY_KWIN_LOG:+--log "$COPPY_KWIN_LOG"} -- \
        env CHECK_TARGET_DIR="$target_dir" CHECK_REPO="$repo" bash "$script" --inner "$section"
}

# kde_setup: the variables, the helpers' processes and their cleanup.
kde_setup() {
    BIN="$CHECK_TARGET_DIR/debug"
    KDE_INPUT="$BIN/kde-input"
    source "$CHECK_REPO/tests/support/kde-input.sh"
    GSETTINGS_SCHEMA_DIR="$(dirname "$(find -L "$CHECK_TARGET_DIR" -path '*coppy-*/out/schemas/gschemas.compiled' | head -1)")"
    export GSETTINGS_SCHEMA_DIR
    # A file both gsettings and the app read: the 26.04 image has no dconf.
    export GSETTINGS_BACKEND=keyfile
    TMP="$(mktemp -d -t coppy-kde.XXXXXX)"
    LOG="$TMP/app.log" WATCH="$TMP/watch" NOTES="$TMP/notifications"
    touch "$LOG" "$WATCH"
    APP_PID="" PIDS=() MARK=0
    trap kde_cleanup EXIT
    set_to welcome-shown true
    set_to open-preview-automatically false
    kde_input_allow
    # A seat whose only keyboard leaves with each `input` crashes GDK 4.18 (C-109).
    "$KDE_INPUT" do sleep 1200000 &
    PIDS+=($!)
    kde_watch "$WATCH"
    PIDS+=("$WATCH_PID")
    dbus-monitor --session "interface='org.freedesktop.Notifications',member='Notify'" >"$NOTES" 2>/dev/null &
    PIDS+=($!)
}
kde_cleanup() {
    kill ${APP_PID:+"$APP_PID"} ${PIDS[@]+"${PIDS[@]}"} 2>/dev/null
    rm -rf "$TMP"
}
fail() {
    echo "Failed: $1" >&2
    { echo "--- app"; tail -n 30 "$LOG"; echo "--- KWin"; tail -n 12 "$WATCH"; } >&2
    exit 1
}
# until_ok <what> <command...>: the command succeeds within 5 s.
until_ok() {
    local what="$1" _
    shift
    for _ in $(seq 1 250); do
        "$@" && return 0
        sleep 0.02
    done
    fail "$what"
}
input() { "$KDE_INPUT" do "$@"; }
set_to() { gsettings set io.github.smlblr.Coppy "$1" "$2"; }
count() { grep -Fc -- "$1" "$2" || true; }
logged() { [[ "$(count "$1" "$LOG")" -ge "${2:-1}" ]]; }
notified() { [[ "$(count 'member=Notify' "$NOTES")" -ge "$1" ]]; }

# Coppy's own .desktop file, which allows fake input, naming this build: KWin compares an absolute Exec= with
# the client's program and looks up no bare name (C-113).
allow_app() {
    sed "s#^Exec=/usr/bin/coppy\$#Exec=$BIN/coppy#" "$CHECK_REPO/crates/app/data/io.github.smlblr.Coppy.desktop" \
        >"$XDG_DATA_HOME/applications/io.github.smlblr.Coppy.desktop"
}
start_app() {
    env XDG_DATA_HOME="$TMP/data" COPPY_KWIN_SCRIPT="$CHECK_REPO/packaging/kwin/coppy.js" \
        RUST_LOG=info,coppy=debug,coppy_desktop=debug COPPY_DEBUG_TIMING=1 "$@" "$BIN/coppy" >"$LOG" 2>&1 &
    APP_PID=$!
    until_ok "capture never attached" logged "kde capture: bound"
    until_ok "the script never ran" logged "kwin script: running"
}
# copy <text>: a copy by another program, without a window.
copy() {
    printf '%s' "$1" >"$TMP/copied"
    "$BIN/kde-source" --type "text/plain;charset=utf-8=$TMP/copied" --type "text/plain=$TMP/copied" >"$TMP/source" &
    PIDS+=($!)
    until_ok "the copy was not taken" grep -q owned "$TMP/source"
    sleep 0.3
}

# window <file> <app id> [width height]: a window that logs its text, keys and focus.
window() {
    local file="$1"
    shift
    KDE_WINDOW_TIMES=1 "$BIN/kde-window" "$@" >"$file" 2>/dev/null &
    WINDOW_PID=$!
    PIDS+=("$WINDOW_PID")
    until_ok "the window $1 never became active" active_is "$1"
}
text_is() { [[ "$(grep '^text=' "$1" | tail -n 1)" == "text=$2" ]]; }

# The popup's events since the last `mark`, as KWin told them.
mark() { MARK="$(wc -l <"$WATCH")"; }
events() { tail -n "+$((MARK + 1))" "$WATCH" | jq -c "select(.app == \"coppy\" and .layer == 3 and (.event | IN($1)))"; }
popup_shown() { [[ -n "$(events '"added"')" ]]; }
popup_gone() { [[ -n "$(events '"removed"')" ]]; }
active_is() { [[ "$(jq -r 'select(.event == "active") | .app' "$WATCH" | tail -n 1)" == "$1" ]]; }
open_popup() {
    mark
    input press alt key v release alt
    until_ok "no popup after Alt+V" popup_shown
    until_ok "the popup did not take the focus" active_is coppy
    sleep 0.1
}
