#!/usr/bin/env bash
# A selection pastes into the window the popup was opened from, in headless KWin of a target with real keys
# (TASK-5.3.1, C-113); `select`: the clipboard without focus, `coppy select --paste` and clearing (TASK-5.3.2).
#   COPPY_TARGET=debian-13|ubuntu-26.04 COPPY_DESKTOP=kde scripts/check-paste-kde.sh [paste|hundred|select|apps]
# `paste` (default): each case once. `hundred`: 100 pastes, their loss count and P50/P95 from the Return key
# to the text's arrival (COPPY_PASTES=n changes the count). Headless timings are not §14's. `apps`: into the real Konsole and Kate.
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

# Plasma's own terminal and editor, whose shortcuts are theirs to choose (TASK-5.3.4).
if [[ "$2" == apps ]]; then
    allow_app
    start_app
    copy from-the-history
    # app <id> <command...>: starts it and waits until KWin calls it active; the first start builds Qt's caches.
    app() {
        local id="$1"
        shift
        "$@" >"$TMP/$id.log" 2>&1 &
        PIDS+=($!)
        for _ in $(seq 1 400); do active_is "$id" && break; sleep 0.05; done
        active_is "$id" || { tail -n 5 "$TMP/$id.log" >&2; fail "$id never became active"; }
        sleep 1
    }
    # paste_into <id>: the history's first item, chosen in the popup.
    paste_into() {
        local before
        before="$(deliveries)"
        open_popup
        input key return
        until_ok "$1: no delivery" selected "$before"
        outcome_is Pasted || fail "$1: not pasted"
        until_ok "$1 did not get the focus back" active_is "$1"
        sleep 0.5
    }
    printf 'IFS= read -r line\nprintf %%s "$line" >"$1"\nsleep 60\n' >"$TMP/read-line"
    app org.kde.konsole konsole --nofork -e bash "$TMP/read-line" "$TMP/konsole-got"
    paste_into org.kde.konsole
    input key return
    until_ok "Konsole read no line" test -e "$TMP/konsole-got"
    sleep 0.2
    [[ "$(cat "$TMP/konsole-got")" == from-the-history ]] || fail "Konsole got \"$(cat "$TMP/konsole-got")\""
    echo "Konsole: the item is at the prompt"
    : >"$TMP/kate.txt"
    app org.kde.kate kate --new "$TMP/kate.txt"
    paste_into org.kde.kate
    input press ctrl key s release ctrl
    until_ok "Kate did not save the item" grep -qx from-the-history "$TMP/kate.txt"
    echo "Kate: the item is in the document"
    echo "check-paste-kde.sh apps: all passed on $COPPY_TARGET"
    exit 0
fi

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
    [[ "$(at 50)" -le 80 && "$(at 95)" -le 150 ]] || fail "over the budget of P50 80 ms and P95 150 ms"
    exit 0
fi

if [[ "$2" == select ]]; then
    set_to suppress-clear-alert true
    allow_app
    start_app
    window "$FIRST" org.example.First 700 400
    coppy() { XDG_DATA_HOME="$TMP/data" XDG_CURRENT_DESKTOP=KDE timeout 20 "$BIN/coppy" "$@"; }
    stored_is() { [[ "$("$BIN/examples/read_history" count "$TMP/data/coppy")" == "$1" ]]; }
    times_copied() { coppy get 1 --json | jq .number_of_copies; }
    copied_times() { [[ "$(times_copied)" == "$1" ]]; }
    # offer <type=file>...: a copy by another program.
    offer() {
        local args=() type
        for type in "$@"; do args+=(--type "$type"); done
        "$BIN/kde-source" "${args[@]}" >"$TMP/source" &
        PIDS+=($!)
        until_ok "the copy was not taken" grep -q owned "$TMP/source"
    }
    # pasted <type> <file>: a paste of the type yields the file's bytes. wl-paste may take the focus.
    pasted() {
        timeout 20 wl-paste -n -t "$1" >"$TMP/pasted" || fail "no paste of $1"
        cmp -s "$2" "$TMP/pasted" || fail "$1 came back changed ($(stat -c %s "$2") bytes, got $(stat -c %s "$TMP/pasted"))"
    }
    first_active() { until_ok "the window is not active again" active_is org.example.First; sleep 0.1; }

    printf 'three kinds' >"$TMP/text"
    printf '<b>three</b> kinds' >"$TMP/html"
    printf '{\\rtf1 {\\b three} kinds}' >"$TMP/rtf"
    offer "text/plain;charset=utf-8=$TMP/text" "text/html=$TMP/html" "text/rtf=$TMP/rtf"
    until_ok "the item was not stored" stored_is 1
    copy in-between
    until_ok "the second item was not stored" stored_is 2
    coppy select 2 >/dev/null || fail "select 2 exited $?"
    types="$(timeout 5 wl-paste --list-types)"
    for type in $(coppy get 1 --json | jq -r '.types[]') application/x-coppy; do
        grep -Fxq -- "$type" <<<"$types" || fail "select does not offer $type"
    done
    pasted "text/plain;charset=utf-8" "$TMP/text"
    pasted text/html "$TMP/html"
    pasted text/rtf "$TMP/rtf"
    stored_is 2 || fail "the selection was recorded as a new item"
    echo "select: text, HTML and RTF offered and byte-equal"

    head -c $((5 * 1024 * 1024)) /dev/zero | tr '\0' 'L' >"$TMP/large"
    offer "text/plain;charset=utf-8=$TMP/large"
    until_ok "the large item was not stored" stored_is 3
    copies="$(times_copied)"
    coppy select 1 >/dev/null || fail "select of the 5 MiB item exited $?"
    pasted "text/plain;charset=utf-8" "$TMP/large"
    until_ok "the copy count did not rise by one" copied_times $((copies + 1))
    stored_is 3 || fail "the large selection was recorded as a new item"
    echo "select: 5 MiB whole, no new item, one more copy"

    printf 'file:///tmp/one.txt\r\nfile:///tmp/two%%20words.txt\r\n' >"$TMP/uris"
    printf 'copy\nfile:///tmp/one.txt\nfile:///tmp/two%%20words.txt' >"$TMP/copied-files"
    offer "text/uri-list=$TMP/uris"
    until_ok "the files were not stored" stored_is 4
    copy after-the-files
    until_ok "the item after the files was not stored" stored_is 5
    coppy select 2 >/dev/null || fail "select of the files exited $?"
    pasted text/uri-list "$TMP/uris"
    pasted x-special/gnome-copied-files "$TMP/copied-files"
    echo "select: files as a list and as a file manager's copy"

    # A reader that stops: the next copy is captured while its pipe is full.
    timeout 20 wl-paste -n -t "text/plain;charset=utf-8" | sleep 8 &
    PIDS+=($!)
    sleep 0.5
    started="$(date +%s%3N)"
    copy after-the-stall
    until_ok "a stalled reader held up capture" stored_is 6
    echo "a stalled reader: the next copy was stored within $(($(date +%s%3N) - started)) ms"
    first_active

    set_to cli-paste false
    sleep 0.2
    coppy select 1 --paste >"$TMP/out" 2>&1 || fail "select --paste with cli-paste off exited $?"
    grep -q "Pasting from the command line is off" "$TMP/out" || fail "no notice with cli-paste off: $(cat "$TMP/out")"
    sleep 0.5
    [[ "$(count 'key=' "$FIRST")" == 0 ]] || fail "cli-paste off: a key was sent"
    set_to cli-paste true
    sleep 0.2
    coppy select 1 --paste >/dev/null || fail "select --paste exited $?"
    until_ok "select --paste did not paste" text_is "$FIRST" after-the-stall
    echo "select --paste: copies and says so with cli-paste off, pastes with it on"

    # no_paste <case>: select --paste succeeds, sends no key and notifies.
    no_paste() {
        local notes keys
        notes="$(count 'member=Notify' "$NOTES")" keys="$(count 'key=' "$FIRST")"
        coppy select 1 --paste >/dev/null || fail "$1: select --paste exited $?"
        until_ok "$1: no notification" notified $((notes + 1))
        sleep 0.3
        [[ "$(count 'key=' "$FIRST")" == "$keys" ]] || fail "$1: a key was sent"
        [[ "$(grep -F 'select: pasted' "$LOG" | tail -n 1)" == *NoTarget* ]] || fail "$1: the outcome is not NoTarget"
    }
    open_popup
    no_paste "the popup is open"
    input key escape
    until_ok "the popup stayed" popup_gone
    first_active

    # Clearing, each way, from a clipboard that holds something.
    empty() { [[ "$(timeout 5 wl-paste -n 2>/dev/null | wc -c)" == 0 ]]; }
    # owned_empty: zero bytes that Coppy owns. An ownerless clipboard is refilled by Plasma (C-114).
    owned_empty() { empty && timeout 5 wl-paste --list-types 2>/dev/null | grep -Fxq application/x-coppy; }
    set_to clear-system-clipboard true
    copy to-clear-1
    empty && fail "the clipboard was empty before the clear"
    coppy clear --yes >/dev/null || fail "clear exited $?"
    until_ok "coppy clear did not leave an empty clipboard of its own" owned_empty
    first_active
    copy to-clear-2
    open_popup
    input press ctrl press alt key backspace release alt release ctrl
    until_ok "the popup's Clear did not empty the history" stored_is 0
    until_ok "the popup's Clear did not leave an empty clipboard of its own" owned_empty
    stored_is 0 || fail "the empty clipboard was recorded"
    first_active
    copy before-the-last-window
    kill "$WINDOW_PID"
    sleep 0.5
    no_paste "the last window closed"
    set_to clear-on-quit true
    sleep 0.2
    kill -TERM "$APP_PID"
    wait "$APP_PID" || true
    APP_PID=""
    empty || fail "quitting left the clipboard full"
    stored_is 0 || fail "quitting left the history"
    echo "clear: empty after coppy clear, Clear in the popup and a quit"

    start_app
    printf x >"$TMP/one"
    offer "text/plain;charset=utf-8=$TMP/one"
    until_ok "the item was not stored" stored_is 1
    no_paste "no window was ever reported"
    echo "select --paste without a target: copies and notifies"
    echo "check-paste-kde.sh select: all passed on $COPPY_TARGET"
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
window "$TERMINAL" org.gnome.Ptyxis 600 300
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

# Cycling: the second V comes while the popup has the focus, and the release pastes the second row (C-118).
set_to paste-by-default true
sleep 0.3
input press ctrl key a release ctrl key backspace
until_ok "the entry was not cleared" text_is "$FIRST" ""
before="$(deliveries)"
mark
input press alt key v sleep 500 key v sleep 300 release alt
until_ok "cycling: no delivery" selected "$before"
outcome_is Pasted || fail "cycling: not pasted"
until_ok "cycling: the second row did not arrive" text_is "$FIRST" first-item
echo "cycling: releasing Alt pastes the second row"
echo "check-paste-kde.sh: all passed on $COPPY_TARGET"
