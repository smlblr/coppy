#!/usr/bin/env bash
# One E10 case inside its own headless shell (TASK-3.4.4); tests/e2e/e10.sh starts the shell with
# the options that produce the case. Records what GNOME reports for the extension, then runs the
# in-app flow (`popup::loop_tests::flow_e10`) against the shell's real answer.
set -euo pipefail
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
source "$SCRIPT_DIR/lib.sh"

CASE="${1:?a case name}"
RESULTS="$ARCHIVE_DIR/e10-result.md"
TMP_DIR="$(mktemp -d -t coppy-e10.XXXXXX)"
SM_PID=""
cleanup() { [[ -z "$SM_PID" ]] || kill "$SM_PID" 2>/dev/null || true; settings_restore; rm -rf "$TMP_DIR"; }
trap cleanup EXIT
fail() { echo "E10 $CASE FAILED: $1" >&2; exit 1; }

printf '\n## %s\n\n' "$CASE" >>"$RESULTS"
[[ "$(gsettings get io.github.smlblr.Coppy clear-on-quit)" == "false" ]] || fail "clear-on-quit is on"

if [[ "$CASE" == installed-this-session ]]; then
    # The shell started without the extension: copy it in now. GNOME 50 does not rescan at runtime.
    "$REPO_ROOT/scripts/install-extension.sh" --data-dir "$XDG_DATA_HOME" >/dev/null
    sleep 3
fi
INFO="$(gdbus call --session --dest org.gnome.Shell.Extensions --object-path /org/gnome/Shell/Extensions \
    --method org.gnome.Shell.Extensions.GetExtensionInfo coppy@smlblr.github.io 2>&1 || true)"
echo "- GetExtensionInfo: \`${INFO:0:300}\`" >>"$RESULTS"

# The recording SessionManager stand-in (never the real one): refuse to run where one already exists.
[[ "$(gdbus call --session --dest org.freedesktop.DBus --object-path /org/freedesktop/DBus \
    --method org.freedesktop.DBus.NameHasOwner org.gnome.SessionManager 2>/dev/null)" != "(true,)" ]] \
    || fail "org.gnome.SessionManager is already owned: this is not an isolated headless session"
gjs -m "$REPO_ROOT/tests/support/session-manager.js" "$TMP_DIR/session.log" >/dev/null 2>&1 &
SM_PID=$!
for _ in $(seq 1 50); do
    [[ "$(gdbus call --session --dest org.freedesktop.DBus --object-path /org/freedesktop/DBus \
        --method org.freedesktop.DBus.NameHasOwner org.gnome.SessionManager 2>/dev/null)" == "(true,)" ]] && break
    sleep 0.1
done

STORE="$TMP_DIR/store"
mkdir -p "$STORE"
run_loop e10 "$RESULTS" "$STORE" COPPY_E10_CASE="$CASE" ${COPPY_E10_LANGUAGE:+COPPY_E10_LANGUAGE="$COPPY_E10_LANGUAGE"} \
    || fail "the in-app flow failed (see $ARCHIVE_DIR/loop-e10.log)"

LOGOUTS=0
[[ -f "$TMP_DIR/session.log" ]] && LOGOUTS="$(grep -c '^Logout(0)$' "$TMP_DIR/session.log" || true)"
case "$CASE" in
    # The banner's Log out button is clicked wherever the shell asks for a logout (C-070).
    protocol-skew | installed-this-session) WANT=1 ;;
    *) WANT=0 ;;
esac
[[ "$LOGOUTS" == "$WANT" ]] || fail "the SessionManager stand-in saw $LOGOUTS Logout(0) call(s), expected $WANT"
echo "- SessionManager stand-in: $LOGOUTS Logout(0) call(s)" >>"$RESULTS"
