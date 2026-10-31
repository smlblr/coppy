#!/usr/bin/env bash
# D-Bus activation of the app through the packaged service file (TASK-4.2.1), and the extension starting
# the app on a shortcut (TASK-4.2.2), inside the headless shell with no app running.
# The harness has no systemd user manager, so dbus-daemon falls back to `Exec=`: the service file is
# a copy of packaging/dbus's with `Exec=` pointed at a wrapper around the debug build, written into
# $XDG_DATA_HOME/dbus-1/services after the bus is up and picked up on ReloadConfig.
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"

cd "$REPO_ROOT"
TARGET_DIR="$("$SCRIPT_DIR/target-dir.sh")"
export CARGO_TARGET_DIR="$TARGET_DIR"
cargo build -p coppy --bin coppy
APP_BIN="$TARGET_DIR/debug/coppy"
SCHEMA_DIR="$(dirname "$(find -L "$TARGET_DIR" -path '*coppy-*/out/schemas/gschemas.compiled' | head -1)")"

OUT_DIR="$(mktemp -d -t coppy-activation.XXXXXX)"
trap 'rm -rf "$OUT_DIR" 2>/dev/null || true' EXIT INT TERM

cat >"$OUT_DIR/inner.sh" <<'INNER'
#!/usr/bin/env bash
set -euo pipefail
APP_BIN="$1"
export GSETTINGS_SCHEMA_DIR="$2"
OUT="$3"
SERVICE_SRC="$4"
CLIENT_JS="$5"

TS_DEST=io.github.smlblr.CoppyTestSource
TS_PATH=/io/github/smlblr/CoppyTestSource
TS_IFACE=io.github.smlblr.CoppyTestSource1
APP_NAME=io.github.smlblr.Coppy
APP_LOG="$OUT/app.log"
SERVICES="$XDG_DATA_HOME/dbus-1/services"

fail() { echo "CHECK FAILED: $*" >&2; [[ -f "$APP_LOG" ]] && tail -30 "$APP_LOG" >&2; exit 1; }
bus() { gdbus call --session --dest org.freedesktop.DBus --object-path /org/freedesktop/DBus --method "org.freedesktop.DBus.$1" "${@:2}"; }
owned() { [[ "$(bus NameHasOwner "$APP_NAME")" == "(true,)" ]]; }
ts() { gdbus call --session --dest "$TS_DEST" --object-path "$TS_PATH" --method "$TS_IFACE.$1" "${@:2}"; }
now_ms() { date +%s%3N; }

# `Exec=` is a wrapper: the activated app keeps the log, the schemas and the data dir of this run.
cat >"$OUT/coppy-wrapper.sh" <<WRAP
#!/bin/sh
export GSETTINGS_SCHEMA_DIR='$GSETTINGS_SCHEMA_DIR' RUST_LOG=coppy=debug,info COPPY_HISTORY_SIZE=65535
exec '$APP_BIN' >>'$APP_LOG' 2>&1
WRAP
chmod +x "$OUT/coppy-wrapper.sh"

install_service() { # <Exec=> value
    mkdir -p "$SERVICES"
    sed "s#^Exec=.*#Exec=$1#" "$SERVICE_SRC" >"$SERVICES/$APP_NAME.service"
    bus ReloadConfig >/dev/null
}
stop_app() {
    local pid
    pid="$(bus GetConnectionUnixProcessID "$APP_NAME" 2>/dev/null | sed -n 's/^(uint32 \([0-9]*\),)$/\1/p')"
    if [[ -n "$pid" ]]; then kill -TERM "$pid" 2>/dev/null || true; fi
    for _ in $(seq 1 100); do owned || return 0; sleep 0.1; done
    fail "the app did not leave the bus"
}

echo "=== TASK-4.2.1: activation through the service file ==="
grep -qx "SystemdService=coppy.service" "$SERVICE_SRC" || fail "the packaged service file does not name coppy.service"
install_service "$OUT/coppy-wrapper.sh"
owned && fail "the app is running before the check started"
out="$(bus StartServiceByName "$APP_NAME" 0)"
[[ "$out" == "(uint32 1,)" ]] || fail "StartServiceByName answered $out, not (uint32 1,)"
owned || fail "the name has no owner after StartServiceByName answered 1"
for _ in $(seq 1 100); do grep -Fq "bridge state: Ok" "$APP_LOG" && break; sleep 0.1; done
grep -Fq "bridge state: Ok" "$APP_LOG" || fail "the activated app never reached bridge state: Ok"
out="$(bus StartServiceByName "$APP_NAME" 0)"
[[ "$out" == "(uint32 2,)" ]] || fail "a second StartServiceByName answered $out, not (uint32 2,)"
echo "ok: activation answered 1 then 2; bridge state: Ok"
stop_app

install_service /bin/false
start="$(now_ms)"
err=0; out="$(bus StartServiceByName "$APP_NAME" 0 2>&1)" || err=$?
elapsed=$(( $(now_ms) - start ))
[[ $err -ne 0 && "$out" == *"Spawn.ChildExited"* ]] || fail "a failing service answered rc=$err: $out"
(( elapsed < 5000 )) || fail "the failing service took ${elapsed} ms to answer"
owned && fail "a failing service left an owner"
echo "ok: Exec=/bin/false answers Spawn.ChildExited in ${elapsed} ms"
echo "$elapsed" >"$OUT/false-ms"
INNER
chmod +x "$OUT_DIR/inner.sh"

"$SCRIPT_DIR/headless-shell.sh" --no-desktop-entry --extension "coppy-test-source@smlblr.github.io" -- \
    "$OUT_DIR/inner.sh" "$APP_BIN" "$SCHEMA_DIR" "$OUT_DIR" "$REPO_ROOT/packaging/dbus/io.github.smlblr.Coppy.service" \
    "$REPO_ROOT/tests/support/popup-client.js"
echo "check-activation.sh: OK"
