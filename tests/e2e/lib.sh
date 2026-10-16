#!/usr/bin/env bash
# Shared functions and environment setup for E2E flows (E1, E5, E9).
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"
WORKSPACE_ROOT="$(cd "$REPO_ROOT/../.." && pwd)"
DATE_STR="$(date +%Y-%m-%d)"
ARCHIVE_DIR="${WORKSPACE_ROOT}/verification-archive/${DATE_STR}_Phase-1.3"
mkdir -p "$ARCHIVE_DIR"

TEST_SOURCE_DEST="io.github.smlblr.LinuxxyTestSource"
TEST_SOURCE_OBJ="/io/github/smlblr/LinuxxyTestSource"
TEST_SOURCE_IFACE="io.github.smlblr.LinuxxyTestSource1"

# run.sh resolves and builds into LINUXXY_TARGET_DIR before entering the harness; a missing
# binary is an error, never a search elsewhere (Phase-1.3 test review, finding 3).
find_bin() {
    local name="$1" dir="${LINUXXY_TARGET_DIR:?run through tests/e2e/run.sh}"
    for candidate in "$dir/debug/$name" "$dir/debug/examples/$name"; do
        if [[ -x "$candidate" ]]; then
            echo "$candidate"
            return 0
        fi
    done
    echo "lib.sh: $name not found under $dir/debug" >&2
    return 1
}

APP_BIN="$(find_bin linuxxy)"
READ_HIST_BIN="$(find_bin read_history)"
X11_SOURCE_BIN="$(find_bin x11-source)"

start_app() {
    local data_dir="$1"
    local log_file="$2"
    mkdir -p "$data_dir"
    XDG_DATA_HOME="$data_dir" RUST_LOG=info "$APP_BIN" >"$log_file" 2>&1 &
    local app_pid=$!
    for _ in $(seq 1 60); do
        if grep -Fq "bridge state: Ok" "$log_file" 2>/dev/null; then
            break
        fi
        sleep 0.05
    done
    if ! grep -Fq "bridge state: Ok" "$log_file" 2>/dev/null; then
        echo "lib.sh: app (PID $app_pid) failed to reach bridge state: Ok" >&2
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

set_clipboard_text() {
    local mime="$1"
    local text="$2"
    gdbus call --session --dest "$TEST_SOURCE_DEST" --object-path "$TEST_SOURCE_OBJ" \
        --method "$TEST_SOURCE_IFACE.SetText" "$mime" "$text" >/dev/null
}

set_clipboard_file() {
    local mime="$1"
    local file_path="$2"
    gdbus call --session --dest "$TEST_SOURCE_DEST" --object-path "$TEST_SOURCE_OBJ" \
        --method "$TEST_SOURCE_IFACE.SetFile" "$mime" "$file_path" >/dev/null
}
