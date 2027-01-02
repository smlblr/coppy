#!/usr/bin/env bash
# Integration check for the app↔extension bridge health check, both directions (TASK-0.3.1).
# Inside the isolated headless shell it proves: the running app reports `bridge state: Ok` with
# protocol 1 and the shell's own version; a second launch exits 0 without taking the name; the state
# follows the extension being disabled and re-enabled; the extension logs the app appearing and
# vanishing; and a non-Shell owner of the bridge name yields `Missing (name held by a non-Shell owner)`, never `Ok`.
set -euo pipefail
source "$(dirname "$(realpath "${BASH_SOURCE[0]}")")/target-exec.sh"; coppy_desktop_gate gnome-only "GnomeBridge1 exists only in GNOME Shell"; coppy_reexec_in_target "$(realpath "$0")" "$@"

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"

cd "$REPO_ROOT"
# Build before the harness: compiling inside it wastes the readiness window (TASK-0.3.1).
cargo build ${COPPY_APP_FEATURES:-} -p coppy
COPPY_TARGET_DIR="$("$SCRIPT_DIR/target-dir.sh")"
export COPPY_TARGET_DIR

OUT="$(mktemp -d -t coppy-check-bridge.XXXXXX)"

cat >"$OUT/inner.sh" <<'INNER'
set -euo pipefail

OUT="$1"
APP_BIN="$COPPY_TARGET_DIR/debug/coppy"
BRIDGE_DEST="io.github.smlblr.Coppy.GnomeBridge"
APP_PID=""
SQUATTER_PID=""

cleanup() {
    for pid in "$APP_PID" "$SQUATTER_PID"; do
        if [[ -n "$pid" ]] && kill -0 "$pid" 2>/dev/null; then
            kill -TERM "$pid" 2>/dev/null || true
            wait "$pid" 2>/dev/null || true
        fi
    done
}
trap cleanup EXIT

fail() {
    echo "check-bridge: FAIL: $1" >&2
    exit 1
}

# True when a log line ENDS with the given text: the bridge-state lines carry an optional
# parenthetical reason, and the check pins which one this step must produce (TASK-3.1.5).
log_has_line() {
    awk -v expected="$1" '
        index($0, expected) && substr($0, length($0) - length(expected) + 1) == expected { found = 1 }
        END { exit !found }
    ' "$2"
}

has_bridge_owner() {
    gdbus call --session --dest org.freedesktop.DBus --object-path /org/freedesktop/DBus \
        --method org.freedesktop.DBus.NameHasOwner "$BRIDGE_DEST"
}

expected_shell="$(gnome-shell --version | awk '{print $3}')"
ok_line="bridge state: Ok protocol=1 shell=$expected_shell"

# 1. The app sees the bridge as Ok (the health check, app side).
RUST_LOG=info "$APP_BIN" >"$OUT/app-ok.log" 2>&1 &
APP_PID=$!
for _ in $(seq 1 100); do
    grep -Fq "$ok_line" "$OUT/app-ok.log" && break
    kill -0 "$APP_PID" 2>/dev/null || fail "app exited before logging '$ok_line'"
    sleep 0.1
done
grep -Fq "$ok_line" "$OUT/app-ok.log" || fail "app never logged '$ok_line' (see $OUT/app-ok.log)"

# 2. The extension sees the app appear (the health check, extension side).
for _ in $(seq 1 100); do
    grep -Fq 'coppy: app present' "$COPPY_SHELL_LOG" && break
    sleep 0.1
done
grep -Fq 'coppy: app present' "$COPPY_SHELL_LOG" || fail "extension never logged 'coppy: app present'"

# 2a. A second launch exits 0 and leaves the first instance owning the app's name (M0 gate 5).
app_owner() {
    gdbus call --session --dest org.freedesktop.DBus --object-path /org/freedesktop/DBus \
        --method org.freedesktop.DBus.GetNameOwner io.github.smlblr.Coppy
}
owner_before="$(app_owner)"
second_code=0
"$APP_BIN" >"$OUT/app-second.log" 2>&1 || second_code=$?
[[ "$second_code" == 0 ]] || fail "a second coppy exited $second_code (see $OUT/app-second.log)"
[[ "$(app_owner)" == "$owner_before" ]] || fail "a second coppy changed the owner of io.github.smlblr.Coppy"

# 2b. The running app follows the extension being disabled and enabled again (M0 gate 7).
# Since TASK-3.1.5 a loaded-but-disabled extension prints the reason, so match that line.
gone_line='bridge state: Missing (extension disabled)'
gnome-extensions disable coppy@smlblr.github.io
for _ in $(seq 1 50); do
    log_has_line "$gone_line" "$OUT/app-ok.log" && break
    sleep 0.1
done
log_has_line "$gone_line" "$OUT/app-ok.log" || fail "app never logged '$gone_line' after the extension was disabled"
gnome-extensions enable coppy@smlblr.github.io
for _ in $(seq 1 50); do
    [[ "$(grep -Fc "$ok_line" "$OUT/app-ok.log")" -ge 2 ]] && break
    sleep 0.1
done
[[ "$(grep -Fc "$ok_line" "$OUT/app-ok.log")" -ge 2 ]] || fail "app never returned to '$ok_line' after the extension was re-enabled"

# 3. The extension sees the app vanish again.
kill "$APP_PID"
wait "$APP_PID" 2>/dev/null || true
APP_PID=""
for _ in $(seq 1 50); do
    grep -Fq 'coppy: app gone' "$COPPY_SHELL_LOG" && break
    sleep 0.1
done
grep -Fq 'coppy: app gone' "$COPPY_SHELL_LOG" || fail "extension never logged 'coppy: app gone' after 'coppy: app present'"

# 4. A non-Shell owner of the bridge name is not trusted (Phase-0.2 carry-over). The squatter
# serves ProtocolVersion=1, so only the Shell-ownership rule keeps the state at Missing.
gnome-extensions disable coppy@smlblr.github.io
for _ in $(seq 1 50); do
    [[ "$(has_bridge_owner)" == "(false,)" ]] && break
    sleep 0.1
done
[[ "$(has_bridge_owner)" == "(false,)" ]] || fail "GnomeBridge still owned after disabling the extension"

cat >"$OUT/squatter.js" <<'SQUATTER'
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';

const XML = `<node>
  <interface name="io.github.smlblr.Coppy.GnomeBridge1">
    <property name="ProtocolVersion" type="u" access="read"/>
    <property name="ShellVersion" type="s" access="read"/>
  </interface>
</node>`;

const impl = {
    get ProtocolVersion() {
        return 1;
    },
    get ShellVersion() {
        return '0.squatter';
    },
};

const conn = Gio.DBus.session;
const dbus = Gio.DBusExportedObject.wrapJSObject(XML, impl);
dbus.export(conn, '/io/github/smlblr/Coppy/GnomeBridge');
Gio.bus_own_name_on_connection(conn, 'io.github.smlblr.Coppy.GnomeBridge', Gio.BusNameOwnerFlags.NONE, null, null);
GLib.MainLoop.new(null, false).run();
SQUATTER

gjs -m "$OUT/squatter.js" >"$OUT/squatter.log" 2>&1 &
SQUATTER_PID=$!
for _ in $(seq 1 50); do
    [[ "$(has_bridge_owner)" == "(true,)" ]] && break
    sleep 0.1
done
[[ "$(has_bridge_owner)" == "(true,)" ]] || fail "the squatter never claimed $BRIDGE_DEST (see $OUT/squatter.log)"

miss_line='bridge state: Missing (name held by a non-Shell owner)'
RUST_LOG=info "$APP_BIN" >"$OUT/app-missing.log" 2>&1 &
APP_PID=$!
for _ in $(seq 1 100); do
    grep -Fq "$miss_line" "$OUT/app-missing.log" && break
    kill -0 "$APP_PID" 2>/dev/null || fail "app exited before logging '$miss_line'"
    sleep 0.1
done
grep -Fq "$miss_line" "$OUT/app-missing.log" || fail "app trusted a non-Shell bridge owner: no '$miss_line' (see $OUT/app-missing.log)"
if grep -Fq 'bridge state: Ok' "$OUT/app-missing.log"; then
    fail "app reported Ok from a non-Shell bridge owner (see $OUT/app-missing.log)"
fi

kill "$APP_PID" "$SQUATTER_PID"
wait "$APP_PID" 2>/dev/null || true
wait "$SQUATTER_PID" 2>/dev/null || true
APP_PID=""
SQUATTER_PID=""

echo "check-bridge: ok — app: '$ok_line'; second launch: exit 0, owner kept; disable/enable: '$gone_line' then Ok; extension: 'app present' then 'app gone'; non-Shell owner: '$miss_line'"
INNER

set +e
"$SCRIPT_DIR/headless-shell.sh" --log "$OUT/shell.log" -- bash "$OUT/inner.sh" "$OUT"
code=$?
set -e

echo "check-bridge: logs in $OUT"
exit "$code"
