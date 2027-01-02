#!/usr/bin/env bash
# The panel icon, start and quit on Plasma, in headless KWin of a target (TASK-5.3.3, C-115). `kde-input tray`
# stands in for Plasma's tray; the real tray, login and logout are Phase-5.4's.
#   COPPY_TARGET=debian-13|ubuntu-26.04 COPPY_DESKTOP=kde scripts/check-tray-kde.sh
set -euo pipefail
source "$(dirname "$(realpath "${BASH_SOURCE[0]}")")/../tests/support/kde-session.sh"
if [[ "${1:-}" != --inner ]]; then
    [[ "${COPPY_DESKTOP:-gnome}" == kde ]] || { echo "KDE only: check-tray-kde.sh — run with COPPY_DESKTOP=kde COPPY_TARGET=<t>"; exit 0; }
    source "$(dirname "$(realpath "${BASH_SOURCE[0]}")")/target-exec.sh"
    [[ -n "${COPPY_TARGET:-}" ]] || { echo "check-tray-kde.sh: needs COPPY_TARGET=debian-13|ubuntu-26.04: this machine has no KWin" >&2; exit 2; }
    coppy_reexec_in_target "$(realpath "$0")" "$@"
    kde_session "$(realpath "$0")" tray
fi

kde_setup
set_to paste-by-default true
set_to show-in-panel true
allow_app
FIRST="$TMP/first" TRAY="$TMP/tray"
mkfifo "$TMP/to-tray"
"$KDE_INPUT" tray <"$TMP/to-tray" >"$TRAY" &
PIDS+=($!)
exec 9>"$TMP/to-tray"
sent_more() { [[ "$(count 'sent ' "$TRAY")" -gt "$1" ]]; }
# tray <who> <command...>: a call by the tray's host, by the watcher's owner or by a stranger.
tray() {
    local n
    n="$(count 'sent ' "$TRAY")"
    echo "$*" >&9
    until_ok "no answer to $*" sent_more "$n"
    tail -n 1 "$TRAY" | grep -q ': ok$' || fail "$*: $(tail -n 1 "$TRAY")"
}
registered() { [[ "$(count 'registered ' "$TRAY")" -ge "$1" ]]; }
key_is() { [[ "$(gsettings get io.github.smlblr.Coppy "$1")" == "$2" ]]; }
frame() { events '"added","moved"' | tail -n 1 | jq -r '.frame | map(round) | join(" ")'; }
work_area_is() { [[ "$(grep -F 'outputs changed' "$LOG" | tail -n 1)" == *"y: $1, width: 1920, height: $2 }"* ]]; }
app_ended() { ! kill -0 "$APP_PID" 2>/dev/null; }
close_popup() {
    until_ok "the popup did not take the focus" active_is coppy
    sleep 0.1
    input key escape
    until_ok "the popup stayed" popup_gone
    until_ok "the window is not active again" active_is org.example.First
    sleep 0.1
}

# The package's autostart entry and the command its unit runs.
entry="$(grep -rl --include='*.desktop' 'start coppy.service' "$CHECK_REPO/packaging" | head -n 1)"
grep -Eq '^(OnlyShowIn|NotShowIn)=' "$entry" && fail "the autostart entry names desktops"
grep -qx 'Exec=systemctl --user start coppy.service' "$entry" || fail "the autostart entry does not start the unit"
unit="$CHECK_REPO/packaging/systemd/coppy.service"
grep -qx 'ExecStart=/usr/bin/coppy' "$unit" || fail "the unit starts something else"
kwin_unit="$(sed -n 's/^After=\(plasma-.*\)/\1/p' "$unit")"
[[ -n "$kwin_unit" && -f "/usr/lib/systemd/user/$kwin_unit" ]] || fail "this target has no KWin unit '$kwin_unit' for Coppy's to stop before"
start_app
until_ok "capture not attached" logged "capture attached"
until_ok "the item was not registered" registered 1
echo "start: the entry names no desktop, its unit's command reaches capture and the script; it stops before $kwin_unit"

# A panel that comes, and the click on the icon in it.
window "$FIRST" org.example.First 700 400
"$BIN/kde-window" --panel 40 >/dev/null 2>&1 &
panel=$!
PIDS+=("$panel")
until_ok "the panel's work area was not reported" work_area_is 40 1040
until_ok "the window is not active" active_is org.example.First
copy from-the-tray
mark
tray host activate 1800 20
until_ok "no popup after Activate" popup_shown
until_ok "the popup did not take the focus" active_is coppy
sleep 0.2
read -r x y w h < <(frame)
[[ "$y" == 40 && $((x + w)) == 1920 ]] || fail "the popup is not at the icon in the work area: $x $y $w $h"
input key return
until_ok "the popup stayed" popup_gone
until_ok "the click's popup did not paste into the window before it" text_is "$FIRST" from-the-tray
until_ok "the window is not active again" active_is org.example.First
echo "Activate(1800, 20): the popup at $x,$y ($w x $h) under a 40 px panel, Return pasted"
mark
tray host activate 0 0
until_ok "no popup after Activate(0, 0)" popup_shown
sleep 0.2
read -r x y w h < <(frame)
middle=$((2 * x + w - 1920))
[[ "${middle#-}" -le 2 && "$y" -ge 40 ]] || fail "0,0 is not centred: $x $y $w $h"
echo "Activate(0, 0): centred at $x,$y"
close_popup

for who in stranger watcher; do
    mark
    refusals="$(count 'tray event ignored' "$LOG")"
    tray "$who" activate 1800 20
    tray "$who" menu 1
    tray "$who" menu 5
    sleep 0.5
    popup_shown && fail "a $who opened the popup"
    [[ "$(count 'tray event ignored' "$LOG")" == $((refusals + 3)) ]] || fail "a $who was not refused three times"
done
key_is ignore-events false || fail "a stranger paused capture"
for member in Activate Event; do
    grep -F 'tray event ignored' "$LOG" | grep -q "member=\"$member\"" || fail "no refusal names $member"
done
echo "a stranger and the watcher's owner: refused and logged by kind"

mark
tray host menu 6
until_ok "Open Coppy opened nothing" popup_shown
close_popup
tray host menu 1
until_ok "Pause capture did not pause" key_is ignore-events true
tray host menu 1
until_ok "Pause capture did not resume" key_is ignore-events false
tray host secondary
until_ok "the middle click did not pause" key_is ignore-events true
tray host secondary
until_ok "the middle click did not resume" key_is ignore-events false
tray host menu 2
until_ok "Ignore next copy did not pause" key_is ignore-events true
until_ok "Ignore next copy is not for one copy" key_is ignore-only-next-event true
copy ignored-once
until_ok "the ignored copy did not end the pause" key_is ignore-events false
preferences_shown() {
    [[ -n "$(tail -n "+$((MARK + 1))" "$WATCH" | jq -c 'select(.event == "added" and (.app | test("coppy"; "i")))')" ]]
}
mark
tray host menu 4
until_ok "Preferences opened nothing" preferences_shown
tray host menu 5
until_ok "Quit did not end the app" app_ended
code=0
wait "$APP_PID" || code=$?
[[ "$code" == 0 ]] || fail "Quit ended with $code"
echo "menu: Open, Pause, Ignore next, Preferences and Quit do what they say"

# The app has quit and D-Bus can start it: a panel change must not, a press must, and it opens the popup.
reload_bus() { gdbus call --session --dest org.freedesktop.DBus --object-path / --method org.freedesktop.DBus.ReloadConfig >/dev/null; }
services="$XDG_DATA_HOME/dbus-1/services"
mkdir -p "$services"
{
    for name in WAYLAND_DISPLAY XDG_RUNTIME_DIR XDG_CONFIG_HOME XDG_CACHE_HOME XDG_CURRENT_DESKTOP HOME LANG GSETTINGS_SCHEMA_DIR \
        GSETTINGS_BACKEND DBUS_SESSION_BUS_ADDRESS; do
        printf 'export %s=%q\n' "$name" "${!name}"
    done
    printf 'export XDG_DATA_HOME=%q COPPY_KWIN_SCRIPT=%q RUST_LOG=info,coppy=debug,coppy_desktop=debug\n' \
        "$TMP/data" "$CHECK_REPO/packaging/kwin/coppy.js"
    printf 'echo $$ >%q\nexec %q >%q 2>&1\n' "$TMP/activated" "$BIN/coppy" "$LOG"
} >"$TMP/activated.sh"
printf '[D-BUS Service]\nName=io.github.smlblr.Coppy\nExec=/bin/bash %s\n' "$TMP/activated.sh" >"$services/coppy.service"
reload_bus
kill "$panel"
sleep 1.5
[[ ! -e "$TMP/activated" ]] || fail "a work area change started the app after it quit"
mark
started="$(date +%s%3N)"
input press alt key v release alt
for _ in $(seq 1 300); do popup_shown && break; sleep 0.02; done
[[ -e "$TMP/activated" ]] || fail "a press did not start the app"
APP_PID="$(cat "$TMP/activated")"
popup_shown || fail "the press that started the app opened no popup"
echo "start on a press: the popup opened $(($(date +%s%3N) - started)) ms after the key; a panel change started nothing"
rm "$services/coppy.service"
reload_bus
close_popup
kill -TERM "$APP_PID"
until_ok "the app stayed" app_ended

# Clear history on quit, by the signal systemd sends at a logout.
left() { "$BIN/examples/read_history" count "$TMP/data/coppy"; }
quit_by_signal() {
    kill -TERM "$APP_PID"
    wait "$APP_PID" || fail "SIGTERM ended the app with $?"
}
start_app
copy to-pin
open_popup
input press alt key p release alt
sleep 0.3
close_popup
copy not-pinned
sleep 0.3
before="$(left)"
[[ "$before" -ge 2 ]] || fail "only $before items before the quit"
quit_by_signal
[[ "$(left)" == "$before" ]] || fail "SIGTERM with the switch off changed the history"
set_to clear-on-quit true
start_app
quit_by_signal
[[ "$(left)" == 1 ]] || fail "SIGTERM with the switch on left $(left) items, not the pin"
set_to clear-on-quit false
echo "SIGTERM: $before items kept with the switch off, the pin alone with it on"

# A script that does not greet at first is loaded again, and the loss is logged once.
echo '// says nothing' >"$TMP/late.js"
env XDG_DATA_HOME="$TMP/data" COPPY_KWIN_SCRIPT="$TMP/late.js" RUST_LOG=info "$BIN/coppy" >"$LOG" 2>&1 &
APP_PID=$!
until_ok "a silent script was not noticed" logged "kwin script: not running"
cp "$CHECK_REPO/packaging/kwin/coppy.js" "$TMP/late.js"
for _ in $(seq 1 100); do logged "kwin script: running" && break; sleep 0.1; done
logged "kwin script: running" || fail "the script was not loaded again"
[[ "$(count 'kwin script: not running' "$LOG")" == 1 ]] || fail "the loss was logged more than once"
echo "a script that stayed silent is loaded again without a restart, one log line"
echo "check-tray-kde.sh: all passed on $COPPY_TARGET"
