#!/usr/bin/env bash
# The KWin script and KWinBridge1 (TASK-5.2.1) in headless KWin of a target: the script greets the app, a press
# carries the pointer and the work area, window activations arrive, other callers are refused, a missing script
# and a missing clipboard protocol are noticed, and a KWin restart is survived.
#   COPPY_TARGET=debian-13|ubuntu-26.04 COPPY_DESKTOP=kde scripts/check-kwin-bridge.sh
set -euo pipefail
if [[ "${1:-}" != --inner ]]; then
    [[ "${COPPY_DESKTOP:-gnome}" == kde ]] || { echo "KDE only: check-kwin-bridge.sh — run with COPPY_DESKTOP=kde COPPY_TARGET=<t>"; exit 0; }
    source "$(dirname "$(realpath "${BASH_SOURCE[0]}")")/target-exec.sh"
    [[ -n "${COPPY_TARGET:-}" ]] || { echo "check-kwin-bridge.sh: needs COPPY_TARGET=debian-13|ubuntu-26.04: this machine has no KWin" >&2; exit 2; }
    coppy_reexec_in_target "$(realpath "$0")" "$@"

    REPO_ROOT="$(cd "$(dirname "$0")/.." && pwd)"
    TARGET_DIR="$("$REPO_ROOT/scripts/target-dir.sh")"
    (
        cd "$REPO_ROOT"
        cargo build -p coppy --bin coppy
        cargo build -p coppy-core --example read_history
        cargo build --manifest-path tests/support/kde-source/Cargo.toml --target-dir "$TARGET_DIR"
        cargo build --manifest-path tests/support/kde-window/Cargo.toml --target-dir "$TARGET_DIR"
    )
    exec "$REPO_ROOT/scripts/headless-kwin.sh" --target "$COPPY_TARGET" ${COPPY_KWIN_LOG:+--log "$COPPY_KWIN_LOG"} -- \
        env CHECK_TARGET_DIR="$TARGET_DIR" CHECK_SCRIPT="$REPO_ROOT/packaging/kwin/coppy.js" bash "$(realpath "$0")" --inner
fi

BIN="$CHECK_TARGET_DIR/debug"
GSETTINGS_SCHEMA_DIR="$(dirname "$(find -L "$CHECK_TARGET_DIR" -path '*coppy-*/out/schemas/gschemas.compiled' | head -1)")"
export GSETTINGS_SCHEMA_DIR
TMP="$(mktemp -d -t coppy-kwin-bridge.XXXXXX)"
LOG="$TMP/app.log"
APP_PID=""
PIDS=()
cleanup() {
    kill ${APP_PID:+"$APP_PID"} ${PIDS[@]+"${PIDS[@]}"} 2>/dev/null
    rm -rf "$TMP"
}
trap cleanup EXIT
fail() {
    echo "Failed: $1" >&2
    tail -n 30 "$LOG" >&2
    exit 1
}
# The app, with a new log; further arguments are environment settings.
start_app() {
    env XDG_DATA_HOME="$TMP/data" COPPY_KWIN_SCRIPT="$CHECK_SCRIPT" RUST_LOG="info,coppy_desktop=debug" "$@" \
        "$BIN/coppy" >"$LOG" 2>&1 &
    APP_PID=$!
}
stop_app() {
    kill -TERM "$APP_PID"
    wait "$APP_PID" 2>/dev/null || true
    APP_PID=""
}
# wait_log <text> <what> [count]: until the log holds the text count times.
wait_log() {
    for _ in $(seq 1 160); do
        [[ "$(grep -Fc -- "$1" "$LOG")" -ge "${3:-1}" ]] && return 0
        sleep 0.05
    done
    fail "$2"
}
kwin_scripting() { gdbus call --session --dest org.kde.KWin --object-path /Scripting --method "org.kde.kwin.Scripting.$1" "${@:2}"; }
press() {
    gdbus call --session --dest org.kde.kglobalaccel --object-path /component/kwin \
        --method org.kde.kglobalaccel.Component.invokeShortcut coppy-popup >/dev/null
}

"$BIN/kde-window" org.example.First >/dev/null 2>&1 &
PIDS+=($!)
start_app
wait_log "kwin script: running" "the script never said Hello"
wait_log 'app_id="org.example.First"' "the window that was active at start was not reported"
echo "1. the script greets the app and reports the active window"

# Before the first press: an open popup would take the focus the closing window gives up.
"$BIN/kde-window" org.example.Second >/dev/null 2>&1 &
second=$!
wait_log 'app_id="org.example.Second"' "the activated window was not reported"
seen="$(grep -Fc 'app_id="org.example.First"' "$LOG")"
kill "$second"
wait_log 'app_id="org.example.First"' "the window that became active again was not reported" $((seen + 1))
echo "2. window activations are reported"

press
wait_log "kde: shortcut pressed" "the press did not arrive"
line="$(grep -F "kde: shortcut pressed" "$LOG")"
grep -Eq 'pointer=\([0-9]+, [0-9]+\) work_area=Rect \{ x: 0, y: 0, width: 1920, height: 1080 \}' <<<"$line" || fail "no pointer or work area in: $line"
echo "3. a press arrives: ${line#*pressed }"

"$BIN/kde-window" "org.example.Müsik" >/dev/null 2>&1 &
third=$!
wait_log 'field="app_id"' "the window with an unusable id was not refused"
press
wait_log "kde: shortcut pressed" "a window with an unusable id swallowed the press" 2
kill "$third"
echo "3b. the shortcut works over a window with an unusable id"

refused() {
    local out
    out="$(gdbus call --session --dest io.github.smlblr.Coppy --object-path /io/github/smlblr/Coppy/KWinBridge1 \
        --method "io.github.smlblr.Coppy.KWinBridge1.$1" "${@:2}" 2>&1)" && fail "$1 accepted a foreign caller"
    grep -Fq 'io.github.smlblr.Coppy.Error.AccessDenied' <<<"$out" || fail "$1 answered a foreign caller with: $out"
}
refused Hello 1
refused ShortcutActivated '{}'
refused ActiveWindowChanged '{1}' org.example.Forged forged
refused OutputsChanged '[]'
grep -Fq Forged "$LOG" && fail "a forged window reached the app"
echo "4. a foreign caller gets AccessDenied from every method"

stop_app
start_app
wait_log "kwin script: running" "the second start did not load the script"
press
wait_log "kde: shortcut pressed" "no press after the reload"
sleep 0.5
[[ "$(grep -Fc "kde: shortcut pressed" "$LOG")" -eq 1 ]] || fail "one press arrived more than once: two copies of the script run"
echo "5. a second start replaces the script; one press arrives once"

# Coppy's name becomes activatable: what D-Bus would start leaves a mark instead.
services="$XDG_DATA_HOME/dbus-1/services"
reload_bus() { gdbus call --session --dest org.freedesktop.DBus --object-path / --method org.freedesktop.DBus.ReloadConfig >/dev/null; }
mkdir -p "$services"
printf '[D-BUS Service]\nName=io.github.smlblr.Coppy\nExec=/usr/bin/touch %s\n' "$TMP/activated" >"$services/coppy.service"
reload_bus
stop_app
"$BIN/kde-window" org.example.Third >/dev/null 2>&1 &
PIDS+=($!)
sleep 1.5
[[ ! -e "$TMP/activated" ]] || fail "a window switch started the app after it quit"
[[ "$(kwin_scripting isScriptLoaded coppy)" == "(true,)" ]] || fail "the script did not stay loaded after the app quit"
press
for _ in $(seq 1 60); do
    [[ -e "$TMP/activated" ]] && break
    sleep 0.05
done
[[ -e "$TMP/activated" ]] || fail "a press did not activate the app"
rm "$services/coppy.service"
reload_bus
echo "6. after the app quits a window switch does not start it, a press does"

start_app COPPY_KWIN_SCRIPT=/nonexistent/coppy.js
wait_log "kwin script: not running" "a missing script was not noticed"
wait_log "capture attached" "capture did not start without the script"
printf 'kept without the script' >"$TMP/text"
"$BIN/kde-source" --type "text/plain;charset=utf-8=$TMP/text" --hold-ms 5000 >/dev/null 2>&1 &
PIDS+=($!)
"$BIN/examples/read_history" wait_for_count "$TMP/data/coppy" 1 5 >/dev/null || fail "no capture without the script"
stop_app
echo "7. a missing script is noticed and capture records"

start_app COPPY_TEST_NO_DATA_CONTROL=1
wait_log "kde capture: lost" "a missing data-control global was not noticed"
sleep 4
[[ "$(grep -Fc "kde capture: lost" "$LOG")" -eq 1 ]] || fail "each retry logs the loss again"
kill -0 "$APP_PID" || fail "the app ended without data control"
stop_app
echo "8. capture that cannot start is reported once and the app stays"

# A KWin of its own, to end it: the shared one is this script's parent.
export CHECK_TMP="$TMP" CHECK_BIN="$BIN"
dbus-run-session -- bash -euo pipefail -s <<'RESTART' || fail "the KWin restart"
start_kwin() {
    env -u WAYLAND_DISPLAY kwin_wayland --virtual --no-lockscreen --socket coppy-restart >/dev/null 2>&1 &
    KWIN=$!
    for _ in $(seq 1 100); do
        WAYLAND_DISPLAY=coppy-restart wayland-info >/dev/null 2>&1 && return
        sleep 0.1
    done
    echo "the second KWin never came up" >&2
    exit 1
}
start_app() {
    local log="$CHECK_TMP/restart-$1.log"
    env WAYLAND_DISPLAY=coppy-restart XDG_DATA_HOME="$CHECK_TMP/data2" COPPY_KWIN_SCRIPT="$CHECK_SCRIPT" \
        RUST_LOG="info,coppy_desktop=debug" "$CHECK_BIN/coppy" >"$log" 2>&1 &
    APP=$!
    for _ in $(seq 1 160); do
        grep -q "kwin script: running" "$log" && grep -q "capture attached" "$log" && return
        sleep 0.05
    done
    tail -n 20 "$log" >&2
    exit 1
}
start_kwin
start_app 1
kill -KILL "$KWIN"
for _ in $(seq 1 100); do
    kill -0 "$APP" 2>/dev/null || break
    sleep 0.05
done
if kill -0 "$APP" 2>/dev/null; then
    path="the app survived"
    start_kwin
    for _ in $(seq 1 300); do
        [[ "$(grep -c "kde capture: bound" "$CHECK_TMP/restart-1.log")" -ge 2 ]] && break
        sleep 0.05
    done
    [[ "$(grep -c "kwin script: running" "$CHECK_TMP/restart-1.log")" -ge 2 ]] || { echo "the script was not loaded again" >&2; exit 1; }
else
    code=0
    wait "$APP" || code=$?
    [[ "$code" -ne 0 ]] || { echo "the app ended with 0: Restart=on-failure would not bring it back" >&2; exit 1; }
    path="the app ended with $code, which the unit's Restart=on-failure answers"
    start_kwin
    start_app 2
fi
printf 'after the restart' >"$CHECK_TMP/after"
WAYLAND_DISPLAY=coppy-restart "$CHECK_BIN/kde-source" --type "text/plain;charset=utf-8=$CHECK_TMP/after" --hold-ms 5000 >/dev/null 2>&1 &
"$CHECK_BIN/examples/read_history" wait_for_count "$CHECK_TMP/data2/coppy" 1 8 >/dev/null || { echo "no capture after the restart" >&2; exit 1; }
log="$CHECK_TMP/restart-2.log"
[[ -f "$log" ]] || log="$CHECK_TMP/restart-1.log"
gdbus call --session --dest org.kde.kglobalaccel --object-path /component/kwin \
    --method org.kde.kglobalaccel.Component.invokeShortcut coppy-popup >/dev/null
for _ in $(seq 1 100); do
    grep -q "kde: shortcut pressed" "$log" && break
    sleep 0.05
done
grep -q "kde: shortcut pressed" "$log" || { echo "no press after the restart" >&2; tail -n 20 "$log" >&2; exit 1; }
echo "9. KWin restart: $path; the script, a press and capture work again"
kill "$APP" "$KWIN"
RESTART
echo "check-kwin-bridge: all passed"
