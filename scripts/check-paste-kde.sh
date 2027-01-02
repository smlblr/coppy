#!/usr/bin/env bash
# A selection pastes into the window the popup was opened from, in headless KWin of a target with real keys
# (TASK-5.3.1, C-113).
#   COPPY_TARGET=debian-13|ubuntu-26.04 COPPY_DESKTOP=kde scripts/check-paste-kde.sh [paste|hundred]
# `paste` (default): each case once. `hundred`: 100 pastes, their loss count and P50/P95 from the Return key
# to the text's arrival (COPPY_PASTES=n changes the count). Headless timings are not §14's.
set -euo pipefail
source "$(dirname "$(realpath "${BASH_SOURCE[0]}")")/../tests/support/kde-session.sh"
if [[ "${1:-}" != --inner ]]; then
    [[ "${COPPY_DESKTOP:-gnome}" == kde ]] || { echo "KDE only: check-paste-kde.sh — run with COPPY_DESKTOP=kde COPPY_TARGET=<t>"; exit 0; }
    source "$(dirname "$(realpath "${BASH_SOURCE[0]}")")/target-exec.sh"
    [[ -n "${COPPY_TARGET:-}" ]] || { echo "check-paste-kde.sh: needs COPPY_TARGET=debian-13|ubuntu-26.04: this machine has no KWin" >&2; exit 2; }
    coppy_reexec_in_target "$(realpath "$0")" "$@"
    kde_session "$(realpath "$0")" "${1:-paste}"
fi

kde_setup
set_to paste-by-default true
FIRST="$TMP/first"
outcome_is() { [[ "$(grep -F 'paste delivery' "$LOG" | tail -n 1)" == *"outcome=Some($1)"* ]]; }
deliveries() { count 'paste delivery' "$LOG"; }
# selected <n>: more than n selections asked for a paste.
selected() { [[ "$(deliveries)" -gt "$1" ]]; }

if [[ "$2" == hundred ]]; then
    allow_app
    start_app
    window "$FIRST" org.example.First 700 400
    copy alpha-paste
    copy beta-paste
    want=alpha-paste other=beta-paste
    times="$TMP/times" lost=0 total="${COPPY_PASTES:-100}"
    touch "$times"
    for i in $(seq 1 "$total"); do
        input press ctrl key a release ctrl
        open_popup
        # The second row is always the item the last paste did not use.
        sent="$(input key down sleep 30 time key return)"
        for _ in $(seq 1 75); do text_is "$FIRST" "$want" && break; sleep 0.02; done
        if text_is "$FIRST" "$want"; then
            arrived="$(grep -B1 "^text=$want" "$FIRST" | grep '^at=' | tail -n 1)"
            echo $((${arrived#at=} - sent)) >>"$times"
        else
            lost=$((lost + 1))
            echo "paste $i lost: $(grep -F 'paste delivery' "$LOG" | tail -n 1)"
        fi
        until_ok "the popup stayed" popup_gone
        until_ok "the window did not get the focus back" active_is org.example.First
        last="$want" want="$other" other="$last"
    done
    sort -n "$times" -o "$times"
    n="$(wc -l <"$times")"
    at() { sed -n "$(((n * $1 + 99) / 100))p" "$times"; }
    echo "pastes on $COPPY_TARGET: $((total - lost))/$total delivered, P50 $(at 50) ms, P95 $(at 95) ms, max $(at 100) ms"
    [[ "$lost" == 0 ]] || fail "$lost pastes were lost"
    exit 0
fi

# §15 item 25: without the .desktop entry KWin offers no fake input.
start_app
window "$FIRST" org.example.First 700 400
copy first-item
copy second-item
for n in 1 2; do
    open_popup
    input key return
    until_ok "item 25: selection $n was not delivered" selected $((n - 1))
    until_ok "item 25: selection $n has another outcome" outcome_is NoTarget
    until_ok "item 25: selection $n did not notify" notified "$n"
done
[[ "$(count 'does not offer fake input' "$LOG")" == 1 ]] || fail "item 25 was not logged exactly once"
grep -q '^text=.' "$FIRST" && fail "item 25: something was pasted"
[[ "$(timeout 5 wl-paste -n)" == second-item ]] || fail "item 25: the item is not on the clipboard"
until_ok "the window is not active again" active_is org.example.First
echo "item 25: two selections copied and notified, one log line"

# The entry arrives while the app runs, as an install does: pastes start without a restart.
allow_app
pasted=""
for _ in $(seq 1 10); do
    sleep 0.5
    before="$(deliveries)"
    open_popup
    input key return
    until_ok "no delivery after the install" selected "$before"
    outcome_is Pasted && { pasted=1; break; }
done
[[ -n "$pasted" ]] || fail "no paste after the .desktop entry arrived"
until_ok "the text did not arrive" text_is "$FIRST" second-item
until_ok "the combo was not Shift+Insert" grep -qx 'key=<Shift>Insert' "$FIRST"
echo "installed while running: pastes with Shift+Insert"

TERMINAL="$TMP/terminal"
window "$TERMINAL" org.kde.konsole 600 300
terminal_pid="$WINDOW_PID"
before="$(deliveries)"
open_popup
input key return
until_ok "terminal: no delivery" selected "$before"
outcome_is Pasted || fail "terminal: not pasted"
until_ok "a terminal did not get Ctrl+Shift+Insert" grep -qx 'key=<Shift><Control>Insert' "$TERMINAL"
echo "terminal: Ctrl+Shift+Insert"

# A target that closes while the popup is open.
notes="$(count 'member=Notify' "$NOTES")"
before="$(deliveries)"
open_popup
kill "$terminal_pid"
sleep 0.5
input key return
until_ok "closed target: no delivery" selected "$before"
outcome_is Pasted && fail "closed target: pasted somewhere"
until_ok "closed target: no notification" notified $((notes + 1))
[[ "$(timeout 5 wl-paste -n)" == second-item ]] || fail "closed target: the item is not on the clipboard"
echo "closed target: $(grep -oE 'outcome=Some\([A-Za-z]+\)' "$LOG" | tail -n 1), notified, item on the clipboard"
until_ok "the first window is not active again" active_is org.example.First

# held <modifier> <ms> <outcome>: <modifier>+Return with the modifier down that much longer.
held() {
    input press ctrl key a release ctrl key backspace
    until_ok "the entry was not cleared" text_is "$FIRST" ""
    before="$(deliveries)"
    open_popup
    input press "$1" key return sleep "$2" release "$1"
    until_ok "$1 held $2: no delivery" selected "$before"
    outcome_is "$3" || fail "$1 held $2: not $3"
    sleep 0.3
}
# held_once <modifier>: 300 ms, pasted exactly once with the plain combo.
held_once() {
    local keys
    keys="$(count 'key=<Shift>Insert' "$FIRST")"
    held "$1" 300 Pasted
    until_ok "$1 held 300: the text did not arrive" text_is "$FIRST" second-item
    [[ "$(count 'key=<Shift>Insert' "$FIRST")" == $((keys + 1)) ]] || fail "$1 held 300: not exactly one Shift+Insert"
}
held_once ctrl
notes="$(count 'member=Notify' "$NOTES")"
held ctrl 1400 Timeout
text_is "$FIRST" "" || fail "ctrl held 1400: pasted"
until_ok "ctrl held 1400: no notification" notified $((notes + 1))
# The chord that pastes with the settings as shipped.
set_to paste-by-default false
sleep 0.3
held_once alt
echo "Ctrl and Alt held 300 ms: pasted once; Ctrl held 1400 ms: copied and notified"
echo "check-paste-kde.sh: all passed on $COPPY_TARGET"
