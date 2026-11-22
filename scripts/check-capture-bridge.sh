#!/usr/bin/env bash
# Headless round-trip check for GnomeBridge1 capture members (TASK-1.3.1).
# Proves SelectionChanged and ReadSelection under headless gnome-shell with coppy-test-source.
# Acceptance criteria: 4 (a-g), 5 (PRIMARY), and 6 (debug timing lines).
set -euo pipefail
source "$(dirname "$(realpath "${BASH_SOURCE[0]}")")/target-exec.sh"; coppy_desktop_gate gnome-only "capture through the GNOME Shell bridge; KDE capture is checked by check-capture.sh (TASK-5.1.4)"; coppy_reexec_in_target "$(realpath "$0")" "$@"

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"

TMP_DIR="$(mktemp -d -t coppy-capture-check.XXXXXX)"
cleanup() {
    rm -rf "$TMP_DIR" 2>/dev/null || true
}
trap cleanup EXIT INT TERM

NORMAL_LOG="$TMP_DIR/shell_normal.log"
TIMING_LOG="$TMP_DIR/shell_timing.log"
FIXTURE_12M="$TMP_DIR/fixture_12m.bin"
head -c $((12 * 1024 * 1024)) /dev/urandom > "$FIXTURE_12M"

echo "=== Running check-capture-bridge round-trip tests (criteria 4 & 5) ==="
"$SCRIPT_DIR/headless-shell.sh" \
    --log "$NORMAL_LOG" \
    --extension coppy-test-source@smlblr.github.io \
    -- bash -c "
set -euo pipefail

TEST_DIR=\"\$(mktemp -d -t coppy-harness.XXXXXX)\"
cleanup_inner() {
    rm -rf \"\$TEST_DIR\" 2>/dev/null || true
}
trap cleanup_inner EXIT INT TERM

wait_reader() {
    local pid=\"\$1\"
    for _ in \$(seq 1 100); do
        if ! kill -0 \"\$pid\" 2>/dev/null; then
            wait \"\$pid\"
            return
        fi
        sleep 0.05
    done
    kill \"\$pid\" 2>/dev/null || true
    echo 'reader did not see EOF within 5 s' >&2
    return 1
}

TEST_SOURCE_DEST=\"io.github.smlblr.CoppyTestSource\"
TEST_SOURCE_OBJ=\"/io/github/smlblr/CoppyTestSource\"
TEST_SOURCE_IFACE=\"io.github.smlblr.CoppyTestSource1\"
BRIDGE_DEST=\"io.github.smlblr.Coppy.GnomeBridge\"
BRIDGE_OBJ=\"/io/github/smlblr/Coppy/GnomeBridge\"
BRIDGE_IFACE=\"io.github.smlblr.Coppy.GnomeBridge1\"
CLIENT_JS=\"$REPO_ROOT/tests/support/bridge-client.js\"

SIGNALS_FILE=\"\$TEST_DIR/signals.jsonl\"
touch \"\$SIGNALS_FILE\"
gjs -m \"\$CLIENT_JS\" monitor >> \"\$SIGNALS_FILE\" 2>&1 &
MONITOR_PID=\$!
sleep 0.2

# (4a) SetText text/plain 'hello' -> serial 1, from_coppy=false. Second SetText -> serial 2.
echo 'Checking criterion 4a: SetText serial increments...'
gdbus call --session --dest \"\$TEST_SOURCE_DEST\" --object-path \"\$TEST_SOURCE_OBJ\" \
    --method \"\$TEST_SOURCE_IFACE.SetText\" text/plain 'hello' >/dev/null
sleep 0.2
line1=\$(head -n 1 \"\$SIGNALS_FILE\")
s1=\$(echo \"\$line1\" | jq -r .serial)
sel1=\$(echo \"\$line1\" | jq -r .selection)
fl1=\$(echo \"\$line1\" | jq -r .fromCoppy)
mime1=\$(echo \"\$line1\" | jq -c '.mimeTypes')
if [[ \"\$s1\" != \"1\" || \"\$sel1\" != \"clipboard\" || \"\$fl1\" != \"false\" || \"\$mime1\" != '[\"text/plain\"]' ]]; then
    echo \"Criterion 4a failed on first copy: \$line1\" >&2
    exit 1
fi

gdbus call --session --dest \"\$TEST_SOURCE_DEST\" --object-path \"\$TEST_SOURCE_OBJ\" \
    --method \"\$TEST_SOURCE_IFACE.SetText\" text/plain 'second_copy' >/dev/null
sleep 0.2
line2=\$(sed -n '2p' \"\$SIGNALS_FILE\")
s2=\$(echo \"\$line2\" | jq -r .serial)
if [[ \"\$s2\" != \"2\" ]]; then
    echo \"Criterion 4a failed on second copy: expected serial 2, got \$s2\" >&2
    exit 1
fi
echo '  Criterion 4a: OK'

# (4b) SetText application/x-coppy -> from_coppy = true
echo 'Checking criterion 4b: from_coppy detection...'
gdbus call --session --dest \"\$TEST_SOURCE_DEST\" --object-path \"\$TEST_SOURCE_OBJ\" \
    --method \"\$TEST_SOURCE_IFACE.SetText\" application/x-coppy 'marker' >/dev/null
sleep 0.2
line3=\$(sed -n '3p' \"\$SIGNALS_FILE\")
fl3=\$(echo \"\$line3\" | jq -r .fromCoppy)
if [[ \"\$fl3\" != \"true\" ]]; then
    echo \"Criterion 4b failed: expected fromCoppy=true, got \$fl3\" >&2
    exit 1
fi
echo '  Criterion 4b: OK'

# (4c) ReadSelection byte-exact pipe transfer and written=0 (C-013)
echo 'Checking criterion 4c: ReadSelection byte-exact transfer and written=0...'
gdbus call --session --dest \"\$TEST_SOURCE_DEST\" --object-path \"\$TEST_SOURCE_OBJ\" \
    --method \"\$TEST_SOURCE_IFACE.SetText\" text/plain 'exact_payload_hello' >/dev/null
sleep 0.2
line4=\$(tail -n 1 \"\$SIGNALS_FILE\")
s4=\$(echo \"\$line4\" | jq -r .serial)

FIFO_C=\"\$TEST_DIR/pipe_c\"
OUT_C=\"\$TEST_DIR/out_c\"
mkfifo \"\$FIFO_C\"
cat \"\$FIFO_C\" > \"\$OUT_C\" &
CAT_PID=\$!

res_c=\$(gjs -m \"\$CLIENT_JS\" read 1 \"\$s4\" text/plain \"\$FIFO_C\")
wait_reader \"\$CAT_PID\"

if [[ \"\$res_c\" != 'OK written=0' ]]; then
    echo \"Criterion 4c failed: expected 'OK written=0', got '\$res_c'\" >&2
    exit 1
fi
if [[ \"\$(cat \"\$OUT_C\")\" != 'exact_payload_hello' ]]; then
    echo \"Criterion 4c failed: payload mismatch: \$(cat \"\$OUT_C\")\" >&2
    exit 1
fi
echo '  Criterion 4c: OK'

# (4d) ReadSelection with older serial -> Error.Stale and EOF on pipe
echo 'Checking criterion 4d: Stale error and EOF on stale call...'
FIFO_D=\"\$TEST_DIR/pipe_d\"
OUT_D=\"\$TEST_DIR/out_d\"
mkfifo \"\$FIFO_D\"
cat \"\$FIFO_D\" > \"\$OUT_D\" &
CAT_PID=\$!

res_d=\$(gjs -m \"\$CLIENT_JS\" read 1 1 text/plain \"\$FIFO_D\" || true)
wait_reader \"\$CAT_PID\"

if [[ \"\$res_d\" != *'io.github.smlblr.Coppy.Error.Stale'* ]]; then
    echo \"Criterion 4d failed: expected Error.Stale, got '\$res_d'\" >&2
    exit 1
fi
if [[ -s \"\$OUT_D\" ]]; then
    echo \"Criterion 4d failed: reader saw bytes instead of immediate EOF\" >&2
    exit 1
fi
echo '  Criterion 4d: OK'

# (4e) 12 MiB fixture byte-identical transfer
echo 'Checking criterion 4e: 12 MiB file byte-identical transfer...'
gdbus call --session --dest \"\$TEST_SOURCE_DEST\" --object-path \"\$TEST_SOURCE_OBJ\" \
    --method \"\$TEST_SOURCE_IFACE.SetFile\" image/png '$FIXTURE_12M' >/dev/null
sleep 0.3
s5=\$(tail -n 1 \"\$SIGNALS_FILE\" | jq -r .serial)

FIFO_E=\"\$TEST_DIR/pipe_e\"
OUT_E=\"\$TEST_DIR/out_12m.bin\"
mkfifo \"\$FIFO_E\"
cat \"\$FIFO_E\" > \"\$OUT_E\" &
CAT_PID=\$!

res_e=\$(gjs -m \"\$CLIENT_JS\" read 1 \"\$s5\" image/png \"\$FIFO_E\")
wait_reader \"\$CAT_PID\"

if [[ \"\$res_e\" != 'OK written=0' ]]; then
    echo \"Criterion 4e failed: expected 'OK written=0', got '\$res_e'\" >&2
    exit 1
fi
if ! cmp -s '$FIXTURE_12M' \"\$OUT_E\"; then
    echo \"Criterion 4e failed: received 12 MiB does not match original fixture\" >&2
    exit 1
fi
echo '  Criterion 4e: OK'

# (4f) Foreign caller -> AccessDenied, owner -> allowed, owner gone -> refused, re-owned -> allowed
echo 'Checking criterion 4f: Caller authentication (ADR-005, C-003)...'
FIFO_F=\"\$TEST_DIR/pipe_f\"
mkfifo \"\$FIFO_F\"
cat \"\$FIFO_F\" > /dev/null &
CAT_PID=\$!
res_f_foreign=\$(gjs -m \"\$CLIENT_JS\" read 0 \"\$s5\" image/png \"\$FIFO_F\" || true)
wait_reader \"\$CAT_PID\"
if [[ \"\$res_f_foreign\" != *'io.github.smlblr.Coppy.Error.AccessDenied'* ]]; then
    echo \"Criterion 4f failed: expected AccessDenied for foreign caller, got '\$res_f_foreign'\" >&2
    exit 1
fi

FIFO_F2=\"\$TEST_DIR/pipe_f2\"
mkfifo \"\$FIFO_F2\"
cat \"\$FIFO_F2\" > /dev/null &
CAT_PID=\$!
res_f_owner=\$(gjs -m \"\$CLIENT_JS\" read 1 \"\$s5\" image/png \"\$FIFO_F2\" || true)
wait_reader \"\$CAT_PID\"
if [[ \"\$res_f_owner\" != 'OK written=0' ]]; then
    echo \"Criterion 4f failed: owner call failed: \$res_f_owner\" >&2
    exit 1
fi

# The owner's process has exited and released the name: nobody may read now.
FIFO_FG=\"\$TEST_DIR/pipe_fg\"
mkfifo \"\$FIFO_FG\"
cat \"\$FIFO_FG\" > /dev/null &
CAT_PID=\$!
res_f_gone=\$(gjs -m \"\$CLIENT_JS\" read 0 \"\$s5\" image/png \"\$FIFO_FG\" || true)
wait_reader \"\$CAT_PID\"
if [[ \"\$res_f_gone\" != *'io.github.smlblr.Coppy.Error.AccessDenied'* ]]; then
    echo \"Criterion 4f failed: expected AccessDenied once the owner is gone, got '\$res_f_gone'\" >&2
    exit 1
fi

# Screen lock simulation: disable / re-enable extension; verify owner can still read
gnome-extensions disable coppy@smlblr.github.io
sleep 0.2
gnome-extensions enable coppy@smlblr.github.io
sleep 0.3

# SetText after re-enable establishes serial 1
gdbus call --session --dest \"\$TEST_SOURCE_DEST\" --object-path \"\$TEST_SOURCE_OBJ\" \
    --method \"\$TEST_SOURCE_IFACE.SetText\" text/plain 'after_reenable' >/dev/null
sleep 0.2
s6=\$(tail -n 1 \"\$SIGNALS_FILE\" | jq -r .serial)

FIFO_F3=\"\$TEST_DIR/pipe_f3\"
OUT_F3=\"\$TEST_DIR/out_f3\"
mkfifo \"\$FIFO_F3\"
cat \"\$FIFO_F3\" > \"\$OUT_F3\" &
CAT_PID=\$!
res_f_reenable=\$(gjs -m \"\$CLIENT_JS\" read 1 \"\$s6\" text/plain \"\$FIFO_F3\")
wait_reader \"\$CAT_PID\"
if [[ \"\$res_f_reenable\" != 'OK written=0' || \"\$(cat \"\$OUT_F3\")\" != 'after_reenable' ]]; then
    echo \"Criterion 4f failed: read after disable/enable failed: \$res_f_reenable\" >&2
    exit 1
fi
echo '  Criterion 4f: OK'

# (4g) Early close of read end leaves shell alive and returns error within 5s
echo 'Checking criterion 4g: Early close handling and shell survivability...'
gdbus call --session --dest \"\$TEST_SOURCE_DEST\" --object-path \"\$TEST_SOURCE_OBJ\" \
    --method \"\$TEST_SOURCE_IFACE.SetFile\" image/png '$FIXTURE_12M' >/dev/null
sleep 0.2
s7=\$(tail -n 1 \"\$SIGNALS_FILE\" | jq -r .serial)

FIFO_G=\"\$TEST_DIR/pipe_g\"
mkfifo \"\$FIFO_G\"
head -c 1048576 \"\$FIFO_G\" > /dev/null &
HEAD_PID=\$!

start_t=\$(date +%s%3N)
res_g=\$(gjs -m \"\$CLIENT_JS\" read 1 \"\$s7\" image/png \"\$FIFO_G\" || true)
wait \"\$HEAD_PID\" 2>/dev/null || true
end_t=\$(date +%s%3N)

duration=\$((end_t - start_t))
if [[ \"\$duration\" -gt 5000 ]]; then
    echo \"Criterion 4g failed: call took \$duration ms (> 5000 ms)\" >&2
    exit 1
fi
if [[ \"\$res_g\" != *'ERROR'* ]]; then
    echo \"Criterion 4g failed: expected ERROR from transfer into closed pipe, got '\$res_g'\" >&2
    exit 1
fi

proto=\$(gdbus call --session --dest \"\$BRIDGE_DEST\" --object-path \"\$BRIDGE_OBJ\" \
    --method org.freedesktop.DBus.Properties.Get \"\$BRIDGE_IFACE\" ProtocolVersion)
if [[ \"\$proto\" != '(<uint32 1>,)' ]]; then
    echo \"Criterion 4g failed: shell dead or unresponsive after early close: \$proto\" >&2
    exit 1
fi
echo '  Criterion 4g: OK'

# (5) PRIMARY is not emitted and next CLIPBOARD gets contiguous serial
echo 'Checking criterion 5: PRIMARY is never emitted...'
count_before=\$(wc -l < \"\$SIGNALS_FILE\")
gdbus call --session --dest \"\$TEST_SOURCE_DEST\" --object-path \"\$TEST_SOURCE_OBJ\" \
    --method \"\$TEST_SOURCE_IFACE.SetPrimaryText\" 'primary_payload' >/dev/null
sleep 0.3
count_after=\$(wc -l < \"\$SIGNALS_FILE\")
if [[ \"\$count_after\" -ne \"\$count_before\" ]]; then
    echo \"Criterion 5 failed: SelectionChanged emitted for PRIMARY!\" >&2
    exit 1
fi

gdbus call --session --dest \"\$TEST_SOURCE_DEST\" --object-path \"\$TEST_SOURCE_OBJ\" \
    --method \"\$TEST_SOURCE_IFACE.SetText\" text/plain 'after_primary' >/dev/null
sleep 0.2
s8=\$(tail -n 1 \"\$SIGNALS_FILE\" | jq -r .serial)
expected_s8=\$((s7 + 1))
if [[ \"\$s8\" -ne \"\$expected_s8\" ]]; then
    echo \"Criterion 5 failed: serial gap after PRIMARY. Expected \$expected_s8, got \$s8\" >&2
    exit 1
fi
echo '  Criterion 5: OK'

kill -TERM \"\$MONITOR_PID\" 2>/dev/null || true
"

echo "=== Checking criterion 6: Debug timing output ==="
# In the normal run without COPPY_DEBUG_TIMING, verify zero timing lines
if grep -q "coppy: timing" "$NORMAL_LOG"; then
    echo "Criterion 6 failed: timing lines found in normal run log ($NORMAL_LOG)" >&2
    exit 1
fi

# Run again with COPPY_DEBUG_TIMING=1 and verify timing lines are emitted
COPPY_DEBUG_TIMING=1 "$SCRIPT_DIR/headless-shell.sh" \
    --log "$TIMING_LOG" \
    --extension coppy-test-source@smlblr.github.io \
    -- bash -c "
set -euo pipefail
CLIENT_JS=\"$REPO_ROOT/tests/support/bridge-client.js\"
TEST_SOURCE_DEST=\"io.github.smlblr.CoppyTestSource\"
TEST_SOURCE_OBJ=\"/io/github/smlblr/CoppyTestSource\"
TEST_SOURCE_IFACE=\"io.github.smlblr.CoppyTestSource1\"

gdbus call --session --dest \"\$TEST_SOURCE_DEST\" --object-path \"\$TEST_SOURCE_OBJ\" \
    --method \"\$TEST_SOURCE_IFACE.SetText\" text/plain 'timing_check' >/dev/null
sleep 0.2

FIFO_DIR=\"\$(mktemp -d)\"
trap 'rm -rf \"\$FIFO_DIR\"' EXIT
FIFO=\"\$FIFO_DIR/fifo\"
mkfifo \"\$FIFO\"
cat \"\$FIFO\" > /dev/null &
CAT_PID=\$!
gjs -m \"\$CLIENT_JS\" read 1 1 text/plain \"\$FIFO\" >/dev/null
for _ in \$(seq 1 100); do kill -0 \"\$CAT_PID\" 2>/dev/null || break; sleep 0.05; done
if kill -0 \"\$CAT_PID\" 2>/dev/null; then echo 'reader did not see EOF within 5 s' >&2; exit 1; fi
wait \"\$CAT_PID\"
"

owner_lines="$(grep -c "coppy: timing owner-changed serial=" "$TIMING_LOG" || true)"
read_lines="$(grep -c "coppy: timing ReadSelection serial=" "$TIMING_LOG" || true)"
if [[ "$owner_lines" -ne 1 || "$read_lines" -ne 1 ]]; then
    echo "Criterion 6 failed: expected 1 owner-changed and 1 ReadSelection timing line, got $owner_lines and $read_lines ($TIMING_LOG)" >&2
    exit 1
fi
echo "  Criterion 6: OK"

echo "All capture bridge criteria verified successfully."
