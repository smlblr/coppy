#!/usr/bin/env bash
# Shared functions and environment setup for the E2E flows (E1, E5, E9; E2–E4, E7, E8 and the round trip).
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"
source "$REPO_ROOT/scripts/local-env.sh"
DATE_STR="$(date +%Y-%m-%d)"
ARCHIVE_DIR="${E2E_ARCHIVE_DIR:-${COPPY_EVIDENCE_ROOT}/${DATE_STR}_Phase-1.3}"
mkdir -p "$ARCHIVE_DIR"

TEST_SOURCE_DEST="io.github.smlblr.CoppyTestSource"
TEST_SOURCE_OBJ="/io/github/smlblr/CoppyTestSource"
TEST_SOURCE_IFACE="io.github.smlblr.CoppyTestSource1"

# run.sh resolves and builds into COPPY_TARGET_DIR before entering the harness; a missing
# binary is an error, never a search elsewhere (Phase-1.3 test review, finding 3).
find_bin() {
    local name="$1" dir="${COPPY_TARGET_DIR:?run through tests/e2e/run.sh}"
    for candidate in "$dir/debug/$name" "$dir/debug/examples/$name"; do
        if [[ -x "$candidate" ]]; then
            echo "$candidate"
            return 0
        fi
    done
    echo "lib.sh: $name not found under $dir/debug" >&2
    return 1
}

APP_BIN="$(find_bin coppy)"
READ_HIST_BIN="$(find_bin read_history)"
X11_SOURCE_BIN="$(find_bin x11-source)"

# COPPY_DESKTOP=kde (TASK-5.1.4): the flows run in headless KWin, copies come from kde-source, and
# the app is ready once its data-control reader is attached.
if [[ "${COPPY_DESKTOP:-gnome}" == kde ]]; then
    KDE_SOURCE_BIN="$(find_bin kde-source)"
    KDE_INPUT="$(find_bin kde-input)"
    # A file both gsettings and the app read: the 26.04 KDE image has no dconf.
    export GSETTINGS_BACKEND=keyfile
    APP_READY_LINE="capture attached"
    APP_RUST_LOG="info,coppy_desktop::kde=debug"
else
    APP_READY_LINE="bridge state: Ok"
    APP_RUST_LOG="info"
fi

# skipped <results file> <what> <why>: a case this target cannot run, said aloud and in the result file.
skipped() {
    echo "  SKIPPED: $2 — $3"
    echo "- SKIPPED: $2 — $3" >>"$1"
}

# On KDE the test source is a program (TASK-5.3.4). Keeps an input device too: GDK 4.18 crashes when the
# seat's last one leaves (C-109).
KDE_SERVICES=""
kde_services() {
    [[ -z "$KDE_SERVICES" ]] || return 0
    KDE_SERVICES=1
    source "$REPO_ROOT/tests/support/kde-input.sh"
    kde_input_allow
    "$KDE_INPUT" do sleep 1200000 >/dev/null 2>&1 &
    "$(find_bin kde-test-source)" "$KDE_INPUT" >/dev/null 2>&1 &
    gdbus wait --session --timeout 10 "$TEST_SOURCE_DEST"
}

start_app() {
    local data_dir="$1"
    local log_file="$2"
    mkdir -p "$data_dir"
    XDG_DATA_HOME="$data_dir" RUST_LOG="$APP_RUST_LOG" "$APP_BIN" >"$log_file" 2>&1 &
    local app_pid=$!
    # GTK's start in a container probes EGL first and can take over 3 s under load (TASK-4.3.3).
    for _ in $(seq 1 200); do
        if grep -Fq "$APP_READY_LINE" "$log_file" 2>/dev/null; then
            break
        fi
        sleep 0.05
    done
    if ! grep -Fq "$APP_READY_LINE" "$log_file" 2>/dev/null; then
        echo "lib.sh: app (PID $app_pid) failed to reach '$APP_READY_LINE'" >&2
        cat "$log_file" >&2
        kill -9 "$app_pid" 2>/dev/null || true
        return 1
    fi
    echo "$app_pid"
}

stop_app() {
    local app_pid="$1"
    if [[ -n "$app_pid" ]] && kill -0 "$app_pid" 2>/dev/null; then
        kill -TERM "$app_pid" 2>/dev/null || true
        for _ in $(seq 1 40); do
            kill -0 "$app_pid" 2>/dev/null || break
            sleep 0.05
        done
        if kill -0 "$app_pid" 2>/dev/null; then
            kill -KILL "$app_pid" 2>/dev/null || true
        fi
        wait "$app_pid" 2>/dev/null || true
    fi
}

# On KDE a copy is a kde-source process that holds the selection until the next one takes it. Returns
# once it owns the selection; it has read the file by then.
kde_offer() {
    local said owned="" pair args=()
    for pair in "$@"; do args+=(--type "$pair"); done
    said="$(mktemp -t coppy-kde-owned.XXXXXX)"
    "$KDE_SOURCE_BIN" "${args[@]}" --hold-ms 60000 >"$said" 2>/dev/null &
    for _ in $(seq 1 100); do
        grep -qx owned "$said" && { owned=1; break; }
        sleep 0.05
    done
    rm -f "$said"
    [[ -n "$owned" ]] || { echo "kde-source never owned the selection" >&2; return 1; }
}

set_clipboard_text() {
    local mime="$1"
    local text="$2"
    if [[ "${COPPY_DESKTOP:-gnome}" == kde ]]; then
        local file
        file="$(mktemp -t coppy-kde-text.XXXXXX)"
        printf '%s' "$text" >"$file"
        kde_offer "$mime=$file"
        rm -f "$file"
        return
    fi
    gdbus call --session --dest "$TEST_SOURCE_DEST" --object-path "$TEST_SOURCE_OBJ" \
        --method "$TEST_SOURCE_IFACE.SetText" "$mime" "$text" >/dev/null
}

set_clipboard_file() {
    local mime="$1"
    local file_path="$2"
    if [[ "${COPPY_DESKTOP:-gnome}" == kde ]]; then
        kde_offer "$mime=$file_path"
        return
    fi
    gdbus call --session --dest "$TEST_SOURCE_DEST" --object-path "$TEST_SOURCE_OBJ" \
        --method "$TEST_SOURCE_IFACE.SetFile" "$mime" "$file_path" >/dev/null
}

# --- Loop flows (TASK-2.4.1) ---------------------------------------------------------------

ts_call() {
    gdbus call --session --dest "$TEST_SOURCE_DEST" --object-path "$TEST_SOURCE_OBJ" \
        --method "$TEST_SOURCE_IFACE.$1" "${@:2}"
}

# One line per stored item: id, pin, copies, title, MIME types (read_history types).
store_types() {
    "$READ_HIST_BIN" types "$1"
}

wait_for_count() {
    "$READ_HIST_BIN" wait_for_count "$1" "$2" "${3:-10}" >/dev/null
}

# Every key a flow changes is remembered first and written back by settings_restore, which each
# flow runs from its EXIT trap, so a failing step cannot leave a setting behind (PHASE-2.4-PLAN §4).
declare -A E2E_SAVED_SETTINGS=()
settings_set() {
    local key="$1" value="$2"
    if [[ -z "${E2E_SAVED_SETTINGS[$key]+x}" ]]; then
        E2E_SAVED_SETTINGS[$key]="$(gsettings get io.github.smlblr.Coppy "$key")"
    fi
    gsettings set io.github.smlblr.Coppy "$key" "$value"
}
settings_restore() {
    local key
    for key in "${!E2E_SAVED_SETTINGS[@]}"; do
        gsettings set io.github.smlblr.Coppy "$key" "${E2E_SAVED_SETTINGS[$key]}"
    done
}

# Runs the in-process loop test (crates/app/src/popup/loop_tests.rs) on a stopped app's store;
# its RESULT lines go to $2. Extra arguments are VAR=value pairs for the test's environment.
run_loop() {
    local flow="$1" results="$2" store="$3"
    shift 3
    local log="$ARCHIVE_DIR/loop-$flow.log" code=0
    [[ "${COPPY_DESKTOP:-gnome}" != kde ]] || kde_services
    # 46 and 48 send a client no frame while nothing on the stage moves, so a revealer's animation never
    # ends; the test source's moving actor gives them frames (TASK-4.3.3).
    gdbus call --session --dest io.github.smlblr.CoppyTestSource --object-path /io/github/smlblr/CoppyTestSource \
        --method io.github.smlblr.CoppyTestSource1.StartFrameProbe >/dev/null
    env "$@" COPPY_E2E_FLOW="$flow" COPPY_E2E_STORE="$store" COPPY_X11_SOURCE="$X11_SOURCE_BIN" \
        "${COPPY_TEST_BIN:?run through tests/e2e/run.sh}" --ignored --exact \
        popup::loop_tests::popup_loop_e2e --nocapture --test-threads=1 >"$log" 2>&1 || code=$?
    grep -o 'RESULT .*' "$log" | sed 's/^RESULT /- /' >>"$results" || true
    if [[ "$code" -ne 0 ]]; then
        grep -E 'panicked|left:|right:' "$log" >&2 || true
    fi
    return "$code"
}


FIXTURE_BIN="$(find_bin coppy-fixture 2>/dev/null || true)"

# A solid-colour PNG of the given size (an E3 "screenshot" and a round-trip image).
make_png() {
    python3 -I - "$1" "$2" "$3" <<'PY'
import struct, sys, zlib
w, h, path = int(sys.argv[1]), int(sys.argv[2]), sys.argv[3]
row = b"\x00" + bytes((0x35, 0x84, 0xE4)) * w
def chunk(kind, data):
    return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data) & 0xFFFFFFFF)
png = b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", w, h, 8, 2, 0, 0, 0))
png += chunk(b"IDAT", zlib.compress(row * h, 9)) + chunk(b"IEND", b"")
open(path, "wb").write(png)
PY
}

# A selection owner offering several types at once, as browsers and file managers do. Arguments: mime=file pairs.
# On GNOME it comes through XWayland, because the test source's memory source offers one type only; on KDE from a
# Wayland client, as Plasma's programs are.
offer_types() {
    if [[ "${COPPY_DESKTOP:-gnome}" == kde ]]; then
        kde_offer "$@"
        return
    fi
    local args=() pair
    for pair in "$@"; do
        args+=(--target "$pair")
    done
    "$X11_SOURCE_BIN" "${args[@]}" --hold-ms 3000 >/dev/null 2>&1 &
}
