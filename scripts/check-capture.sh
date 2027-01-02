#!/usr/bin/env bash
# Integration check for the GNOME capture backend (TASK-1.3.2).
# Proves:
# 1. Running with no GNOME Shell running enters Missing within 2 s and logs no crashes (Criterion 9).
# 2. Running under XDG_CURRENT_DESKTOP=KDE on X11 logs §15 item 23 and records nothing (Criterion 9, TASK-5.1.3).
# 3. Inside headless GNOME Shell with coppy-test-source, text and ~1MB PNG image are recorded byte-identically (Criterion 7).
# 4. Stderr logs contain no plain text, titles, or 64-hex content hashes (Criterion 8).
# 5. Capture thread utime + stime is measured and stays 0 or unchanged over 10 s while idle (Criterion 10).
set -euo pipefail
source "$(dirname "$(realpath "${BASH_SOURCE[0]}")")/target-exec.sh"; coppy_desktop_gate gnome-only "the KDE capture check is scripts/check-capture-kde.sh"; coppy_reexec_in_target "$(realpath "$0")" "$@"

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"

cd "$REPO_ROOT"

# Build binary and example upfront before entering the harness
echo "=== Building coppy and read_history example ==="
cargo build ${COPPY_APP_FEATURES:-} -p coppy -p coppy-core --example read_history

COPPY_TARGET_DIR="$("$REPO_ROOT/scripts/target-dir.sh")"
export COPPY_TARGET_DIR
APP_BIN="$COPPY_TARGET_DIR/debug/coppy"
READ_HIST_BIN="$COPPY_TARGET_DIR/debug/examples/read_history"

TMP_DIR="$(mktemp -d -t coppy-check-capture.XXXXXX)"
cleanup() {
    rm -rf "$TMP_DIR" 2>/dev/null || true
}
trap cleanup EXIT INT TERM

echo "=== 1. Checking no GNOME Shell running enters Missing within 2 s (Criterion 9b) ==="
NO_SHELL_LOG="$TMP_DIR/no_shell.log"
dbus-run-session -- bash -c "
    RUST_LOG=info '$APP_BIN' >'$NO_SHELL_LOG' 2>&1 &
    PID=\$!
    for _ in \$(seq 1 40); do
        if grep -Fq 'bridge state: Missing' '$NO_SHELL_LOG' 2>/dev/null; then
            break
        fi
        sleep 0.05
    done
    grep -Fq 'bridge state: Missing' '$NO_SHELL_LOG' || {
        echo 'Failed: did not enter Missing within 2 s; log:' >&2
        cat '$NO_SHELL_LOG' >&2
        kill -9 \$PID 2>/dev/null || true
        exit 1
    }
    kill -TERM \$PID 2>/dev/null || true
    wait \$PID 2>/dev/null || true
"
echo "  Criterion 9b: OK"

echo "=== 2. Checking GNOME capture round-trip under headless shell (Criteria 7, 8, 9a, 10) ==="

# Create test fixtures
TEXT_FIXTURE="$TMP_DIR/text_fixture.txt"
printf "check-capture-text-payload-42" > "$TEXT_FIXTURE"

PNG_FIXTURE="$TMP_DIR/image_fixture.png"
python3 -c '
import struct, zlib, sys
width, height = 512, 512
raw_data = b"\x00" + (b"\x80\x00\x00\xff" * width)
raw_all = (raw_data * height)
idat = zlib.compress(raw_all, 1)
extra_len = 1024 * 1024 - len(idat) - 100
with open(sys.argv[1], "wb") as f:
    f.write(b"\x89PNG\r\n\x1a\n")
    ihdr_data = struct.pack(">IIBBBBB", width, height, 8, 6, 0, 0, 0)
    ihdr_crc = zlib.crc32(b"IHDR" + ihdr_data)
    f.write(struct.pack(">I", 13) + b"IHDR" + ihdr_data + struct.pack(">I", ihdr_crc))
    idat_crc = zlib.crc32(b"IDAT" + idat)
    f.write(struct.pack(">I", len(idat)) + b"IDAT" + idat + struct.pack(">I", idat_crc))
    if extra_len > 0:
        padding = b"\x00" * extra_len
        pad_crc = zlib.crc32(b"prND" + padding)
        f.write(struct.pack(">I", extra_len) + b"prND" + padding + struct.pack(">I", pad_crc))
    iend_crc = zlib.crc32(b"IEND")
    f.write(struct.pack(">I", 0) + b"IEND" + struct.pack(">I", iend_crc))
' "$PNG_FIXTURE"

HARNESS_LOG="$TMP_DIR/shell_capture.log"

"$SCRIPT_DIR/headless-shell.sh" \
    --log "$HARNESS_LOG" \
    --extension coppy-test-source@smlblr.github.io \
    -- bash -c "
set -euo pipefail

TEST_SOURCE_DEST=\"io.github.smlblr.CoppyTestSource\"
TEST_SOURCE_OBJ=\"/io/github/smlblr/CoppyTestSource\"
TEST_SOURCE_IFACE=\"io.github.smlblr.CoppyTestSource1\"

APP_BIN=\"$APP_BIN\"
READ_HIST_BIN=\"$READ_HIST_BIN\"
TMP_DIR=\"$TMP_DIR\"
TEXT_FIXTURE=\"$TEXT_FIXTURE\"
PNG_FIXTURE=\"$PNG_FIXTURE\"

# Step 2a: KDE session test (Criterion 9a)
echo 'Checking criterion 9a: KDE on X11 logs desktop: unsupported (not Wayland) and records nothing...'
KDE_DATA=\"\$TMP_DIR/kde_data\"
mkdir -p \"\$KDE_DATA\"
KDE_LOG=\"\$TMP_DIR/kde_app.log\"

XDG_DATA_HOME=\"\$KDE_DATA\" XDG_CURRENT_DESKTOP=KDE XDG_SESSION_TYPE=x11 RUST_LOG=info \"\$APP_BIN\" >\"\$KDE_LOG\" 2>&1 &
KDE_PID=\$!

for _ in \$(seq 1 50); do
    if grep -Fq 'desktop: unsupported (not Wayland)' \"\$KDE_LOG\" 2>/dev/null; then
        break
    fi
    sleep 0.05
done
grep -Fq 'desktop: unsupported (not Wayland)' \"\$KDE_LOG\" || {
    echo 'Failed: KDE app on X11 did not log item 23; log:' >&2
    cat \"\$KDE_LOG\" >&2
    kill -9 \$KDE_PID 2>/dev/null || true
    exit 1
}

# Off GNOME the app never tracks the bridge (TASK-5.1.3): wait until a reader could have attached,
# so the copy below does not land before the app is ready and prove nothing (test review, finding 7).
for _ in \$(seq 1 100); do
    grep -Fq 'store worker ready' \"\$KDE_LOG\" && break
    sleep 0.05
done
grep -Fq 'store worker ready' \"\$KDE_LOG\" || { echo 'Failed: KDE app never got its store ready' >&2; cat \"\$KDE_LOG\" >&2; exit 1; }
sleep 1
if grep -Fq 'bridge state:' \"\$KDE_LOG\"; then
    echo 'Failed: the app tracked the GNOME bridge on a KDE session' >&2
    exit 1
fi

gdbus call --session --dest \"\$TEST_SOURCE_DEST\" --object-path \"\$TEST_SOURCE_OBJ\" \
    --method \"\$TEST_SOURCE_IFACE.SetText\" text/plain 'kde-ignore-me' >/dev/null
sleep 1
if grep -Fq 'capture attached' \"\$KDE_LOG\"; then
    echo 'Failed: the capture worker attached on a KDE session' >&2
    exit 1
fi
if [[ -e \"\$KDE_DATA/coppy/history.sqlite3\" ]]; then
    count=\$(\"\$READ_HIST_BIN\" count \"\$KDE_DATA/coppy\")
    if [[ \"\$count\" -ne 0 ]]; then
        echo \"Failed: KDE session recorded \$count items, expected 0\" >&2
        exit 1
    fi
fi

kill -TERM \$KDE_PID 2>/dev/null || true
wait \$KDE_PID 2>/dev/null || true

# Positive control: the same copy under a GNOME session is stored, so the zero above is the gate.
GNOME_LOG=\"\$TMP_DIR/kde_control.log\"
XDG_DATA_HOME=\"\$KDE_DATA\" XDG_CURRENT_DESKTOP=GNOME RUST_LOG=info \"\$APP_BIN\" >\"\$GNOME_LOG\" 2>&1 &
CONTROL_PID=\$!
for _ in \$(seq 1 100); do
    grep -Fq 'capture attached' \"\$GNOME_LOG\" && break
    sleep 0.05
done
gdbus call --session --dest \"\$TEST_SOURCE_DEST\" --object-path \"\$TEST_SOURCE_OBJ\" \
    --method \"\$TEST_SOURCE_IFACE.SetText\" text/plain 'kde-ignore-me' >/dev/null
\"\$READ_HIST_BIN\" wait_for_count \"\$KDE_DATA/coppy\" 1 5 >/dev/null || {
    echo 'Failed: positive control under GNOME stored nothing' >&2
    cat \"\$GNOME_LOG\" >&2
    kill -9 \$CONTROL_PID 2>/dev/null || true
    exit 1
}
kill -TERM \$CONTROL_PID 2>/dev/null || true
wait \$CONTROL_PID 2>/dev/null || true
echo '  Criterion 9a: OK'

# Step 2b: Main GNOME capture test (Criteria 7, 8, 10)
echo 'Checking criteria 7, 8 & 10: GNOME capture, log redaction, and idle CPU...'
GNOME_DATA=\"\$TMP_DIR/gnome_data\"
mkdir -p \"\$GNOME_DATA\"
GNOME_LOG=\"\$TMP_DIR/gnome_app.log\"

XDG_DATA_HOME=\"\$GNOME_DATA\" RUST_LOG=info \"\$APP_BIN\" >\"\$GNOME_LOG\" 2>&1 &
APP_PID=\$!

for _ in \$(seq 1 100); do
    if grep -Fq 'bridge state: Ok' \"\$GNOME_LOG\" 2>/dev/null; then
        break
    fi
    sleep 0.05
done
grep -Fq 'bridge state: Ok' \"\$GNOME_LOG\" || {
    echo 'Failed: app never reached Ok bridge state; log:' >&2
    cat \"\$GNOME_LOG\" >&2
    kill -9 \$APP_PID 2>/dev/null || true
    exit 1
}

# Find TID of coppy-store thread
CAPTURE_TID=\"\"
for _ in \$(seq 1 50); do
    for comm in /proc/\$APP_PID/task/*/comm; do
        if [[ -f \"\$comm\" ]] && grep -Fq 'coppy-store' \"\$comm\" 2>/dev/null; then
            CAPTURE_TID=\"\$(basename \"\$(dirname \"\$comm\")\")\"
            break 2
        fi
    done
    sleep 0.05
done

if [[ -z \"\$CAPTURE_TID\" ]]; then
    echo 'Failed: could not find coppy-store thread in /proc/\$APP_PID/task/' >&2
    kill -9 \$APP_PID 2>/dev/null || true
    exit 1
fi

# Context switches, not CPU ticks: a timer costing microseconds per wake still reads 0 ticks.
read_ticks() {
    awk '/ctxt_switches/ {s += \$2} END {print s}' \"/proc/\$APP_PID/task/\$CAPTURE_TID/status\"
}

# Copy text
TEXT_PAYLOAD=\$(cat \"\$TEXT_FIXTURE\")
gdbus call --session --dest \"\$TEST_SOURCE_DEST\" --object-path \"\$TEST_SOURCE_OBJ\" \
    --method \"\$TEST_SOURCE_IFACE.SetText\" text/plain \"\$TEXT_PAYLOAD\" >/dev/null

if ! \"\$READ_HIST_BIN\" wait_for_count \"\$GNOME_DATA/coppy\" 1 5; then
    echo \"=== GNOME APP LOG ===\" >&2
    cat \"\$GNOME_LOG\" >&2 || true
    echo \"=== SHELL LOG ===\" >&2
    cat \"\$COPPY_SHELL_LOG\" >&2 || true
    kill -9 \$APP_PID 2>/dev/null || true
    exit 1
fi
DUMPED_TEXT=\"\$TMP_DIR/dumped_text.txt\"
\"\$READ_HIST_BIN\" read_first \"\$GNOME_DATA/coppy\" 1 > \"\$DUMPED_TEXT\"

if ! cmp -s \"\$TEXT_FIXTURE\" \"\$DUMPED_TEXT\"; then
    echo 'Failed: text content mismatch!' >&2
    diff -u \"\$TEXT_FIXTURE\" \"\$DUMPED_TEXT\" >&2 || true
    kill -9 \$APP_PID 2>/dev/null || true
    exit 1
fi
echo '  Text copy verified byte-identical: OK'

# Copy image (~1 MB PNG)
gdbus call --session --dest \"\$TEST_SOURCE_DEST\" --object-path \"\$TEST_SOURCE_OBJ\" \
    --method \"\$TEST_SOURCE_IFACE.SetFile\" image/png \"\$PNG_FIXTURE\" >/dev/null

\"\$READ_HIST_BIN\" wait_for_count \"\$GNOME_DATA/coppy\" 2 5 >/dev/null
DUMPED_PNG=\"\$TMP_DIR/dumped_image.png\"
\"\$READ_HIST_BIN\" read_first \"\$GNOME_DATA/coppy\" 2 > \"\$DUMPED_PNG\"

if ! cmp -s \"\$PNG_FIXTURE\" \"\$DUMPED_PNG\"; then
    echo 'Failed: image content mismatch!' >&2
    kill -9 \$APP_PID 2>/dev/null || true
    exit 1
fi
echo '  Image copy verified byte-identical: OK'

# Verify log redaction (Criterion 8)
if grep -Fq \"\$TEXT_PAYLOAD\" \"\$GNOME_LOG\"; then
    echo \"Failed: plain text payload found in app log!\" >&2
    exit 1
fi

if grep -Eq '[0-9a-fA-F]{64}' \"\$GNOME_LOG\"; then
    echo \"Failed: 64-hex content hash found in app log!\" >&2
    exit 1
fi

if ! grep -Fq 'clipboard item stored id=1' \"\$GNOME_LOG\" || ! grep -Fq 'clipboard item stored id=2' \"\$GNOME_LOG\"; then
    echo \"Failed: expected stored items not reported in log!\" >&2
    exit 1
fi
echo '  Criterion 8 log redaction verified: OK'

# Measure idle CPU over 10 seconds (Criterion 10)
ticks_idle_start=\$(read_ticks)
echo 'Waiting 10 s to measure idle CPU ticks (Criterion 10)...'
sleep 10
ticks_idle_end=\$(read_ticks)
echo \"  Capture thread context switches: start=\$ticks_idle_start, end=\$ticks_idle_end\"
if [[ -z \"\$ticks_idle_start\" || \"\$ticks_idle_end\" -ne \"\$ticks_idle_start\" ]]; then
    echo \"Failed: the capture thread woke while idle: \$ticks_idle_start -> \$ticks_idle_end\" >&2
    kill -9 \$APP_PID 2>/dev/null || true
    exit 1
fi
echo '  Criterion 10 idle CPU verified: OK'

kill -TERM \$APP_PID 2>/dev/null || true
wait \$APP_PID 2>/dev/null || true
"

echo "=== All check-capture.sh criteria passed successfully! ==="
