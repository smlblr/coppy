#!/usr/bin/env bash
# Live smoke for GnomeBridge1's paste members (TASK-2.2.2) — run on your own GNOME 50 session:
# key delivery and clipboard offers exist only for a real client (MEMORY trap), so a headless
# shell cannot prove them. Preconditions: the updated extension is installed AND the session has
# logged out and back in since (an extension only reloads after a logout, PROJECT-PLAN §2.4),
# and the linuxxy app is not running (this script owns the app name while it drives the bridge).
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
CLIENT_JS="$REPO_ROOT/tests/support/popup-client.js"
DATE="$(date +%Y-%m-%d)"
EVIDENCE_DIR="${LINUXXY_EVIDENCE_DIR:-$REPO_ROOT/../../verification-archive/${DATE}_TASK-2.2.2}"
mkdir -p "$EVIDENCE_DIR"
LOG="$EVIDENCE_DIR/live-paste-smoke.log"
: > "$LOG"

fail() {
    echo "FAIL: $*" | tee -a "$LOG"
    exit 1
}

step() {
    echo
    echo "== $* ==" | tee -a "$LOG"
}

confirm() {
    local answer
    read -r -p "$1 [y/N] " answer
    [[ "$answer" == "y" || "$answer" == "Y" ]]
}

[[ "${XDG_CURRENT_DESKTOP:-}" == *GNOME* ]] || fail "not a GNOME session (XDG_CURRENT_DESKTOP=${XDG_CURRENT_DESKTOP:-unset})"
if gdbus call --session --dest org.freedesktop.DBus --object-path /org/freedesktop/DBus \
    --method org.freedesktop.DBus.NameHasOwner io.github.smlblr.Linuxxy | grep -q true; then
    fail "the linuxxy app owns io.github.smlblr.Linuxxy — quit it first (this script must be the owner)"
fi
gnome-extensions info linuxxy@smlblr.github.io | grep -q "State: ACTIVE" || \
    fail "the extension is not ACTIVE — install it and log out and back in (RUNBOOK §5)"
gdbus introspect --session --dest io.github.smlblr.Linuxxy.GnomeBridge \
    --object-path /io/github/smlblr/Linuxxy/GnomeBridge | grep -q ReturnFocusAndPaste || \
    fail "the running extension has no ReturnFocusAndPaste — log out and back in once (RUNBOOK §5), then rerun"

SIGNALS="$(mktemp)"
gjs -m "$CLIENT_JS" monitor --stay-ms=0 > "$SIGNALS" 2>&1 &
MONITOR_PID=$!
trap 'kill "$MONITOR_PID" 2>/dev/null || true; rm -f "$SIGNALS"' EXIT
sleep 1

run_case() {
    # $1 app label, $2 expected app_id, $3 combo, $4 expected terminal answer
    local label="$1" expect_app="$2" combo="$3" terminal_expected="$4"
    step "$label — Alt+V, TargetIsTerminal, $combo"
    local before
    before="$(wc -l < "$SIGNALS")"
    echo "  1) Focus $label  2) press Alt+V once  3) do NOT come back here — the script continues by itself" | tee -a "$LOG"
    echo "  waiting for the shortcut (up to 2 min)..." | tee -a "$LOG"
    for _ in $(seq 1 480); do
        [[ "$(wc -l < "$SIGNALS")" -gt "$before" ]] && break
        sleep 0.25
    done

    local line token app
    line="$(grep ShortcutActivated "$SIGNALS" | tail -n1 || true)"
    [[ -n "$line" && "$(wc -l < "$SIGNALS")" -gt "$before" ]] || \
        fail "$label: no ShortcutActivated observed — focus $label and press Alt+V once"
    token="$(jq -r .token <<<"$line")"
    app="$(jq -r .appId <<<"$line")"
    [[ "$token" != "0" ]] || fail "$label: token 0 — was a window focused at the press?"
    [[ "$app" == "$expect_app" ]] || fail "$label: app_id=$app, expected $expect_app"
    echo "  signal: $line" | tee -a "$LOG"

    # The answer is only meaningful while the token's window still has focus — the user is still
    # in the app, so ask now, before any window of ours takes focus.
    local terminal_out
    terminal_out="$(gjs -m "$CLIENT_JS" terminal "$token" --stay-ms=100 2>&1)"
    echo "  $terminal_out" | tee -a "$LOG"
    [[ "$terminal_out" == *"terminal=$terminal_expected"* ]] || \
        fail "$label: $terminal_out (expected terminal=$terminal_expected)"

    local canary paste_out
    canary="linuxxy-canary-$(date +%s)"
    echo "  a small 'linuxxy-smoke' window will appear, take the clipboard, and paste back into $label" | tee -a "$LOG"
    paste_out="$(gjs -m "$CLIENT_JS" canary-paste "$token" "$combo" "$canary" --stay-ms=1500 2>&1)"
    echo "  $paste_out" | tee -a "$LOG"
    [[ "$paste_out" == *"result=pasted"* ]] || fail "$label: $paste_out (expected result=pasted)"
    confirm "$label: did '$canary' paste into $label?" || fail "$label: the canary did not appear"
}

run_case "GNOME Text Editor" "org.gnome.TextEditor" "shift-insert" "false"
run_case "Ptyxis" "org.gnome.Ptyxis" "ctrl-shift-insert" "true"

echo
echo "All live paste cases passed." | tee -a "$LOG"
echo "Evidence: $LOG"
