#!/usr/bin/env bash
# Run a command inside an isolated headless GNOME Shell with the Linuxxy extension enabled.
# Known limitation (MILESTONE-0-PLAN §8): headless gnome-shell has no real input devices or focus
# history; popup placement (S1) and paste simulation (S3) are verified in the live session.
# Exit codes: command's exit code when the shell started cleanly; 125 on harness/readiness failure.
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "$0")/.." && pwd)"
UUID="linuxxy@smlblr.github.io"
WAYLAND_SOCKET="linuxxy-test"

LOG_DEST=""
NO_EXTENSION=0

while [[ $# -gt 0 ]]; do
    case "$1" in
        --log)
            if [[ $# -lt 2 || -z "$2" ]]; then
                echo "usage: $0 [--log FILE] [--no-extension] -- <command> [args...]" >&2
                exit 125
            fi
            LOG_DEST="$2"
            shift 2
            ;;
        --no-extension)
            NO_EXTENSION=1
            shift
            ;;
        --)
            shift
            break
            ;;
        *)
            echo "usage: $0 [--log FILE] [--no-extension] -- <command> [args...]" >&2
            exit 125
            ;;
    esac
done

if [[ $# -eq 0 ]]; then
    echo "usage: $0 [--log FILE] [--no-extension] -- <command> [args...]" >&2
    exit 125
fi

if [[ -n "$LOG_DEST" ]]; then
    mkdir -p "$(dirname "$LOG_DEST")"
    LOG_DEST="$(cd "$(dirname "$LOG_DEST")" && pwd)/$(basename "$LOG_DEST")"
fi

ROOT="$(mktemp -d -t linuxxy-shell.XXXXXX)"
SHELL_LOG="$ROOT/shell.log"
PID_FILE="$ROOT/shell.pid"
DBUS_RUN_PID=""

stop_pid() {
    local pid="$1"
    if [[ -n "$pid" ]] && kill -0 "$pid" 2>/dev/null; then
        kill -TERM "$pid" 2>/dev/null || true
        for _ in $(seq 1 50); do
            if ! kill -0 "$pid" 2>/dev/null; then
                break
            fi
            sleep 0.1
        done
        if kill -0 "$pid" 2>/dev/null; then
            kill -KILL "$pid" 2>/dev/null || true
        fi
        wait "$pid" 2>/dev/null || true
    fi
}

stop_isolated_bus_children() {
    local marker="XDG_RUNTIME_DIR=$ROOT/run"
    local pid
    local -a pids=()
    for env_file in /proc/[0-9]*/environ; do
        [[ -r "$env_file" ]] || continue
        pid="${env_file#/proc/}"
        pid="${pid%/environ}"
        [[ "$pid" == "$$" ]] && continue
        if { tr '\0' '\n' <"$env_file"; } 2>/dev/null | grep -Fxq "$marker"; then
            pids+=("$pid")
            kill -TERM "$pid" 2>/dev/null || true
        fi
    done
    for _ in $(seq 1 20); do
        local alive=0
        for pid in "${pids[@]}"; do
            kill -0 "$pid" 2>/dev/null && alive=1
        done
        [[ "$alive" -eq 0 ]] && return 0
        sleep 0.1
    done
    for pid in "${pids[@]}"; do
        kill -KILL "$pid" 2>/dev/null || true
    done
}

cleanup() {
    local code=$?
    trap - EXIT INT TERM
    if [[ -f "$PID_FILE" ]]; then
        stop_pid "$(cat "$PID_FILE" 2>/dev/null || true)"
    fi
    if [[ -n "$DBUS_RUN_PID" ]]; then
        stop_pid "$DBUS_RUN_PID"
    fi
    stop_isolated_bus_children
    if [[ -n "$LOG_DEST" && -f "$SHELL_LOG" ]]; then
        cp -f "$SHELL_LOG" "$LOG_DEST" 2>/dev/null || true
    fi
    for _ in $(seq 1 30); do
        fusermount3 -uz "$ROOT/run/doc" 2>/dev/null || true
        fusermount3 -uz "$ROOT/run/gvfs" 2>/dev/null || true
        rm -rf --one-file-system "$ROOT" 2>/dev/null || true
        if [[ ! -e "$ROOT" ]]; then
            break
        fi
        sleep 0.1
    done
    if [[ -e "$ROOT" ]]; then
        echo "headless-shell: teardown left $ROOT behind" >&2
    fi
    exit "$code"
}

trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

mkdir -p "$ROOT/home" "$ROOT/data" "$ROOT/config" "$ROOT/cache" "$ROOT/state"
mkdir -m 700 "$ROOT/run"

export HOME="$ROOT/home"
export XDG_DATA_HOME="$ROOT/data"
export XDG_CONFIG_HOME="$ROOT/config"
export XDG_CACHE_HOME="$ROOT/cache"
export XDG_STATE_HOME="$ROOT/state"
export XDG_RUNTIME_DIR="$ROOT/run"
unset DBUS_SESSION_BUS_ADDRESS WAYLAND_DISPLAY DISPLAY

export LINUXXY_REPO_ROOT="$REPO_ROOT"
export LINUXXY_UUID="$UUID"
export LINUXXY_WAYLAND_SOCKET="$WAYLAND_SOCKET"
export LINUXXY_NO_EXTENSION="$NO_EXTENSION"
export LINUXXY_SHELL_LOG="$SHELL_LOG"
export LINUXXY_PID_FILE="$PID_FILE"

exec 3>&1 4>&2
set +e
# The inner session starts from an environment allow-list (TASK-0.3.1, Phase-0.2 carry-over):
# SSH_AUTH_SOCK, GNOME_KEYRING_CONTROL, AT_SPI_BUS_ADDRESS and the like must not reach the
# isolated shell or the test command. Only PATH, HOME, LANG, XDG_* and the harness' own
# LINUXXY_* contract cross the boundary.
env -i \
    PATH="$PATH" \
    HOME="$HOME" \
    LANG="${LANG:-C.UTF-8}" \
    XDG_DATA_HOME="$XDG_DATA_HOME" \
    XDG_CONFIG_HOME="$XDG_CONFIG_HOME" \
    XDG_CACHE_HOME="$XDG_CACHE_HOME" \
    XDG_STATE_HOME="$XDG_STATE_HOME" \
    XDG_RUNTIME_DIR="$XDG_RUNTIME_DIR" \
    LINUXXY_REPO_ROOT="$LINUXXY_REPO_ROOT" \
    LINUXXY_UUID="$LINUXXY_UUID" \
    LINUXXY_WAYLAND_SOCKET="$LINUXXY_WAYLAND_SOCKET" \
    LINUXXY_NO_EXTENSION="$LINUXXY_NO_EXTENSION" \
    LINUXXY_SHELL_LOG="$LINUXXY_SHELL_LOG" \
    LINUXXY_PID_FILE="$LINUXXY_PID_FILE" \
    dbus-run-session -- bash -c '
set -euo pipefail

stop_inner_shell() {
    local pid="${SHELL_PID:-}"
    if [[ -n "$pid" ]] && kill -0 "$pid" 2>/dev/null; then
        kill -TERM "$pid" 2>/dev/null || true
        for _ in $(seq 1 50); do
            if ! kill -0 "$pid" 2>/dev/null; then
                break
            fi
            sleep 0.1
        done
        if kill -0 "$pid" 2>/dev/null; then
            kill -KILL "$pid" 2>/dev/null || true
        fi
        wait "$pid" 2>/dev/null || true
    fi
}

trap stop_inner_shell EXIT
trap "stop_inner_shell; exit 130" INT
trap "stop_inner_shell; exit 143" TERM
trap "echo \"headless-shell: setup failed at line \$LINENO; last 40 log lines:\" >&4; tail -n 40 \"\$LINUXXY_SHELL_LOG\" >&4 || true; exit 125" ERR

if [[ "$LINUXXY_NO_EXTENSION" -eq 0 ]]; then
    "$LINUXXY_REPO_ROOT/scripts/install-extension.sh" --data-dir "$XDG_DATA_HOME" >/dev/null
fi

gsettings set org.gnome.shell disable-user-extensions false
if [[ "$LINUXXY_NO_EXTENSION" -eq 0 ]]; then
    gsettings set org.gnome.shell enabled-extensions "['\''$LINUXXY_UUID'\'']"
fi
gsettings set org.gnome.shell welcome-dialog-last-shown-version "999"

gnome-shell --headless --wayland --no-x11 --virtual-monitor 1920x1080 --wayland-display "$LINUXXY_WAYLAND_SOCKET" >>"$LINUXXY_SHELL_LOG" 2>&1 3>&- 4>&- &
SHELL_PID=$!
echo "$SHELL_PID" > "$LINUXXY_PID_FILE"

if [[ "$LINUXXY_NO_EXTENSION" -eq 1 ]]; then
    READY_NAME="org.gnome.Shell"
else
    READY_NAME="io.github.smlblr.Linuxxy.GnomeBridge"
fi

READY=0
for _ in $(seq 1 150); do
    if ! kill -0 "$SHELL_PID" 2>/dev/null; then
        break
    fi
    out="$(gdbus call --session \
        --dest org.freedesktop.DBus \
        --object-path /org/freedesktop/DBus \
        --method org.freedesktop.DBus.NameHasOwner \
        "$READY_NAME" 2>/dev/null || true)"
    if [[ "$out" == "(true,)" ]]; then
        READY=1
        break
    fi
    if [[ "$LINUXXY_NO_EXTENSION" -eq 0 ]] && grep -Eq "JS ERROR.*$LINUXXY_UUID|$LINUXXY_UUID.*JS ERROR|Extension $LINUXXY_UUID: Error:" "$LINUXXY_SHELL_LOG" 2>/dev/null; then
        sleep 0.2
        break
    fi
    sleep 0.2
done

if [[ "$READY" -ne 1 ]]; then
    echo "headless-shell: timed out waiting for $READY_NAME; last 40 log lines:" >&4
    tail -n 40 "$LINUXXY_SHELL_LOG" >&4 || true
    exit 125
fi

export WAYLAND_DISPLAY="$LINUXXY_WAYLAND_SOCKET"
trap - ERR
set +e
"$@" >&3 2>&4 3>&- 4>&-
CMD_CODE=$?
set -e
exit "$CMD_CODE"
' -- "$@" >>"$SHELL_LOG" 2>&1 &
DBUS_RUN_PID=$!
wait "$DBUS_RUN_PID"
INNER_CODE=$?
DBUS_RUN_PID=""
set -e
exec 3>&- 4>&-
exit "$INNER_CODE"
