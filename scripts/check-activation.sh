#!/usr/bin/env bash
# D-Bus activation of the app through the packaged service file (TASK-4.2.1), and the extension starting
# the app on a shortcut (TASK-4.2.2), inside the headless shell with no app running.
# The harness has no systemd user manager, so dbus-daemon falls back to `Exec=`: the service file is
# a copy of packaging/dbus's with `Exec=` pointed at a wrapper around the debug build, written into
# $XDG_DATA_HOME/dbus-1/services after the bus is up and picked up on ReloadConfig.
set -euo pipefail
source "$(dirname "$(realpath "${BASH_SOURCE[0]}")")/target-exec.sh"; coppy_desktop_gate gnome-only "starting the app on a shortcut is the extension's (ADR-023); KDE activation is Phase-5.2"; coppy_reexec_in_target "$(realpath "$0")" "$@"

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"

cd "$REPO_ROOT"
TARGET_DIR="$("$SCRIPT_DIR/target-dir.sh")"
export CARGO_TARGET_DIR="$TARGET_DIR"
cargo build ${COPPY_APP_FEATURES:-} -p coppy --bin coppy
cargo build -p coppy-core --example coppy-fixture
FIXTURE_BIN="$TARGET_DIR/debug/examples/coppy-fixture"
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
FIXTURE_BIN="$6"

TS_DEST=io.github.smlblr.CoppyTestSource
TS_PATH=/io/github/smlblr/CoppyTestSource
TS_IFACE=io.github.smlblr.CoppyTestSource1
APP_NAME=io.github.smlblr.Coppy
APP_LOG="$OUT/app.log"
SERVICES="$XDG_DATA_HOME/dbus-1/services"

fail() {
    echo "CHECK FAILED: $*" >&2
    [[ -f "$APP_LOG" ]] && tail -30 "$APP_LOG" >&2
    echo "--- shell log (coppy lines)" >&2
    grep "coppy" "$COPPY_SHELL_LOG" | tail -20 >&2 || true
    exit 1
}
bus() { gdbus call --session --dest org.freedesktop.DBus --object-path /org/freedesktop/DBus --method "org.freedesktop.DBus.$1" "${@:2}"; }
owned() { [[ "$(bus NameHasOwner "$APP_NAME")" == "(true,)" ]]; }
ts() { gdbus call --session --dest "$TS_DEST" --object-path "$TS_PATH" --method "$TS_IFACE.$1" "${@:2}"; }
# Monotonic (a wall clock stepped backwards once during a run).
now_ms() { awk '{print int($1 * 1000)}' /proc/uptime; }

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

# A small history, so `coppy get` has something to print.
"$FIXTURE_BIN" --dir "$XDG_DATA_HOME/coppy" --items 5 --pins 0 >/dev/null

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

echo "=== TASK-4.2.2: the extension starts the app on a shortcut ==="
popup_up() { ts Layout | grep -q "window=coppy-popup|"; }
wait_popup() { # <timeout in 0.1 s steps>
    for _ in $(seq 1 "$1"); do popup_up && return 0; sleep 0.1; done
    return 1
}
shell_log_count() { grep -c "$1" "$COPPY_SHELL_LOG" || true; }
press() { ts TriggerShortcut | sed -n 's/^(int64 \(-\?[0-9]*\),)$/\1/p'; }
reset_app() {
    if owned; then stop_app; fi
    : >"$APP_LOG"
}

# (a) no app running: the press starts it and the popup opens when it is ready.
install_service "$OUT/coppy-wrapper.sh"
reset_app
ts ArmPopupObserver >/dev/null
t0_us="$(press)"
wait_popup 100 || fail "(a) the popup did not appear within 10 s of a press with no app running"
SHELL_MAJOR="$(gnome-shell --version | awk '{split($3, v, "."); print v[1]}')"
if [[ "$SHELL_MAJOR" -ge 50 ]]; then
    for _ in $(seq 1 100); do report="$(ts PopupObserverReport)"; [[ "$report" == *first_frame_us=* && "$report" != *"first_frame=none"* ]] && break; sleep 0.1; done
    frame_us="$(sed -n 's/.*first_frame_us=\([0-9]*\).*/\1/p' <<<"$report")"
    press_to_frame_ms=$(( (frame_us - t0_us) / 1000 ))
    (( press_to_frame_ms > 0 && press_to_frame_ms < 5000 )) || fail "(a) press to first frame read ${press_to_frame_ms} ms: $report"
else
    # 46 and 48 never report a first frame for the app's window in the headless shell, while the same
    # window is shown, sized and placed: the check requires that and leaves the timing to 50 (C-069).
    for _ in $(seq 1 50); do report="$(ts PopupObserverReport)"; [[ "$report" == *later=*,*x* && "$report" != *later=0,0,0x0* ]] && break; sleep 0.1; done
    [[ "$report" == *later=*,*x* && "$report" != *later=0,0,0x0* ]] || fail "(a) the popup was not shown and sized: $report"
    press_to_frame_ms=""
fi
grep -q "shortcut event received" "$APP_LOG" || fail "(a) the app logged no shortcut event"
echo "ok (a): press with no app -> popup shown${press_to_frame_ms:+, first frame after ${press_to_frame_ms} ms}"
[[ -z "$press_to_frame_ms" ]] || echo "$press_to_frame_ms" >"$OUT/press-to-frame-ms"
grep -q "starting the app for a shortcut press" "$COPPY_SHELL_LOG" || fail "(a) the shell log does not show the start"

# (b) a second press while the first waits is ignored: one opening.
reset_app
t0_us="$(press)"; press >/dev/null
wait_popup 100 || fail "(b) no popup after two quick presses"
sleep 2
opened="$(grep -c "popup opened" "$APP_LOG" || true)"
[[ "$opened" == 1 ]] || fail "(b) 'popup opened' appears $opened times after two quick presses"
popup_up || fail "(b) the second press closed the popup"
echo "ok (b): two quick presses -> one opening"

# (c) a service that fails: no popup, the press is dropped, nothing stays stuck.
reset_app
install_service /bin/false
before="$(shell_log_count 'coppy: start failed')"
press >/dev/null
for _ in $(seq 1 50); do (( $(shell_log_count 'coppy: start failed') > before )) && break; sleep 0.1; done
(( $(shell_log_count 'coppy: start failed') > before )) || fail "(c) the shell never logged 'coppy: start failed'"
sleep 1
popup_up && fail "(c) a popup opened although the service failed"
echo "ok (c): Exec=/bin/false -> 'coppy: start failed', no popup"

# (c2) a service that never owns the name: the press is dropped after 5 s.
cat >"$OUT/never.sh" <<NEVER
#!/bin/sh
echo \$\$ >'$OUT/never.pid'
exec sleep 30
NEVER
chmod +x "$OUT/never.sh"
install_service "$OUT/never.sh"
before="$(shell_log_count 'coppy: start timed out')"
started="$(now_ms)"
press >/dev/null
for _ in $(seq 1 100); do (( $(shell_log_count 'coppy: start timed out') > before )) && break; sleep 0.1; done
(( $(shell_log_count 'coppy: start timed out') > before )) || fail "(c2) the shell never logged 'coppy: start timed out'"
waited=$(( $(now_ms) - started ))
# GLib.timeout_add_seconds rounds to the second: the drop may come up to a second early or late.
(( waited >= 4000 && waited < 7500 )) || fail "(c2) the press was dropped after ${waited} ms, not ~5000"
popup_up && fail "(c2) a popup opened"
echo "ok (c2): a service that never owns the name -> 'coppy: start timed out' after ${waited} ms"
# Only the process the wrapper recorded: a pattern could hit someone's own `sleep`.
if [[ -f "$OUT/never.pid" ]]; then kill "$(cat "$OUT/never.pid")" 2>/dev/null || true; fi
sleep 1

# (d) a screen lock (disable, enable) while a press waits: nothing fires afterwards, nothing stays stuck.
# The app comes up 3 s late, after the enable, so a press the old instance leaked would reach it (TASK-5.1.1).
cat >"$OUT/late-wrapper.sh" <<LATE
#!/bin/sh
sleep 3
exec '$OUT/coppy-wrapper.sh'
LATE
chmod +x "$OUT/late-wrapper.sh"
reset_app
install_service "$OUT/late-wrapper.sh"
before="$(shell_log_count 'coppy: start timed out')"
starts="$(shell_log_count 'starting the app for a shortcut press')"
press >/dev/null
for _ in $(seq 1 20); do (( $(shell_log_count 'starting the app for a shortcut press') > starts )) && break; sleep 0.1; done
(( $(shell_log_count 'starting the app for a shortcut press') == starts + 1 )) || fail "(d) precondition: the press was not held for a start before the lock"
gnome-extensions disable coppy@smlblr.github.io
gnome-extensions enable coppy@smlblr.github.io
for _ in $(seq 1 50); do gnome-extensions info coppy@smlblr.github.io | grep -qE 'State: (ACTIVE|ENABLED)' && break; sleep 0.1; done
gnome-extensions info coppy@smlblr.github.io | grep -qE 'State: (ACTIVE|ENABLED)' || fail "(d) precondition: the extension did not come back after the enable"
for _ in $(seq 1 100); do grep -q "store worker ready" "$APP_LOG" 2>/dev/null && break; sleep 0.1; done
grep -q "store worker ready" "$APP_LOG" || fail "(d) precondition: the late app never started"
# A leaked press can arrive only once the app listens; ready comes before that in a slow container.
for _ in $(seq 1 100); do grep -q "shortcut stream subscribed" "$APP_LOG" 2>/dev/null && break; sleep 0.1; done
grep -q "shortcut stream subscribed" "$APP_LOG" || fail "(d) precondition: the late app never subscribed to shortcuts"
sleep 2
(( $(grep -c "shortcut event received" "$APP_LOG" || true) == 0 )) || fail "(d) the press kept before the lock reached the app after the unlock"
(( $(shell_log_count 'coppy: start timed out') == before )) || fail "(d) a press kept before the lock was dropped by the new extension instance"
popup_up && fail "(d) a popup opened after the lock"
sleep 1
echo "ok (d): a press held for a start, then disable and enable: the late app gets no press, nothing fires"

# (c3) after the failures, a working service opens the popup: no stuck state.
install_service "$OUT/coppy-wrapper.sh"
reset_app
press >/dev/null
wait_popup 100 || fail "(c3) the popup did not open after the failed starts"
echo "ok (c3): a working service after failed starts opens the popup"

# (e) the start-up window: the app owns its name but has not said it listens; the press waits for it.
# The app holds its ready name back 1.5 s (debug builds only), so the press always lands in the window.
cat >"$OUT/slow-ready-wrapper.sh" <<SLOW
#!/bin/sh
export COPPY_TEST_READY_DELAY_MS=1500
exec '$OUT/coppy-wrapper.sh'
SLOW
chmod +x "$OUT/slow-ready-wrapper.sh"
install_service "$OUT/slow-ready-wrapper.sh"
reset_app
bus StartServiceByName "$APP_NAME" 0 >/dev/null
starts="$(shell_log_count 'starting the app for a shortcut press')"
press >/dev/null
for _ in $(seq 1 20); do (( $(shell_log_count 'starting the app for a shortcut press') > starts )) && break; sleep 0.1; done
(( $(shell_log_count 'starting the app for a shortcut press') == starts + 1 )) || fail "(e) precondition: the press did not take the wait path (the app was already ready)"
wait_popup 100 || fail "(e) a press between the name and the app's readiness never opened the popup"
sleep 1
opened="$(grep -c "popup opened" "$APP_LOG" || true)"
[[ "$opened" == 1 ]] || fail "(e) 'popup opened' appears $opened times"
echo "ok (e): a press while the app owns its name but is not ready waits and opens the popup once"
install_service "$OUT/coppy-wrapper.sh"

# (f) the CLI starts the app through activation: the wrapper's log exists only when the bus ran it
# (the CLI's own spawn would start `coppy` with no wrapper and no log).
echo "=== TASK-4.2.3: the CLI asks D-Bus activation ==="
reset_app
started="$(now_ms)"
code=0; printed="$(coppy get 2>&1)" || code=$?
(( code == 0 )) || fail "(f) coppy get exited $code with no app running: $printed"
[[ -n "$printed" ]] || fail "(f) coppy get printed nothing"
grep -q "store worker ready" "$APP_LOG" || fail "(f) the app was not started by the service file"
echo "ok (f): coppy get with no app running started it through activation and exited 0 after $(( $(now_ms) - started )) ms"
INNER
chmod +x "$OUT_DIR/inner.sh"

"$SCRIPT_DIR/headless-shell.sh" --no-desktop-entry --extension "coppy-test-source@smlblr.github.io" -- \
    "$OUT_DIR/inner.sh" "$APP_BIN" "$SCHEMA_DIR" "$OUT_DIR" "$REPO_ROOT/packaging/dbus/io.github.smlblr.Coppy.service" \
    "$REPO_ROOT/tests/support/popup-client.js" "$FIXTURE_BIN"
echo "check-activation.sh: OK"
