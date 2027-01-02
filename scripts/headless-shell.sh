#!/usr/bin/env bash
# Run a command inside an isolated headless GNOME Shell with the Coppy extension enabled.
# Known limitation (MILESTONE-0-PLAN §8): headless gnome-shell has no real input devices or focus
# history; popup placement (S1) and paste simulation (S3) are verified in the live session.
# Exit codes: command's exit code when the shell started cleanly; 125 on harness/readiness failure.
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "$0")/.." && pwd)"
UUID="coppy@smlblr.github.io"
WAYLAND_SOCKET="coppy-test"

USAGE="usage: $0 [--target ubuntu-24.04|debian-13|ubuntu-26.10] [--log FILE] [--no-extension] [--install-disabled] [--extension-source DIR] [--ready-name NAME] [--no-desktop-entry] [--extension UUID]... [--virtual-monitor WxH]... [--x11] -- <command> [args...]"
LOG_DEST=""
NO_EXTENSION=0
NO_DESKTOP_ENTRY=0
INSTALL_DISABLED=0
EXTENSION_SOURCE=""
READY_NAME_OVERRIDE=""
X11=0
EXTENSIONS=()
VIRTUAL_MONITORS=()

ORIGINAL_ARGS=("$@")
while [[ $# -gt 0 ]]; do
    case "$1" in
        --target)
            # Runs the harness, and the command after `--`, inside that target's test image (TASK-4.3.1).
            [[ $# -ge 2 && -n "$2" ]] || { echo "$USAGE" >&2; exit 125; }
            export COPPY_TARGET="$2"
            shift 2
            ;;
        --log)
            if [[ $# -lt 2 || -z "$2" ]]; then
                echo "$USAGE" >&2
                exit 125
            fi
            LOG_DEST="$2"
            shift 2
            ;;
        --extension)
            if [[ $# -lt 2 || -z "$2" ]]; then
                echo "$USAGE" >&2
                exit 125
            fi
            EXTENSIONS+=("$2")
            shift 2
            ;;
        --virtual-monitor)
            if [[ $# -lt 2 || -z "$2" ]]; then
                echo "$USAGE" >&2
                exit 125
            fi
            VIRTUAL_MONITORS+=("$2")
            shift 2
            ;;
        --x11)
            # Keep the XWayland server: the only way to open an X11 client (TASK-0.3.4's xterm row).
            X11=1
            shift
            ;;
        --no-extension)
            NO_EXTENSION=1
            shift
            ;;
        --no-desktop-entry)
            NO_DESKTOP_ENTRY=1
            shift
            ;;
        --install-disabled)
            # The extension is installed but not in `enabled-extensions` (E10's "turned off").
            INSTALL_DISABLED=1
            NO_EXTENSION=1
            shift
            ;;
        --extension-source)
            # An extension taken from a directory (E10's protocol-skew and unsupported-shell copies):
            # installed and enabled under the uuid its metadata.json names.
            [[ $# -ge 2 && -d "$2" ]] || { echo "$USAGE" >&2; exit 125; }
            EXTENSION_SOURCE="$(cd "$2" && pwd)"
            NO_EXTENSION=1
            shift 2
            ;;
        --ready-name)
            [[ $# -ge 2 && -n "$2" ]] || { echo "$USAGE" >&2; exit 125; }
            READY_NAME_OVERRIDE="$2"
            shift 2
            ;;
        --)
            shift
            break
            ;;
        *)
            echo "$USAGE" >&2
            exit 125
            ;;
    esac
done

if [[ $# -eq 0 ]]; then
    echo "$USAGE" >&2
    exit 125
fi

# Everything above only parsed: with a target, run the original arguments again inside its image.
if [[ -n "${COPPY_TARGET:-}" && -z "${COPPY_IN_CONTAINER:-}" ]]; then
    source "$REPO_ROOT/scripts/target-exec.sh"
    coppy_reexec_in_target "$REPO_ROOT/scripts/headless-shell.sh" "${ORIGINAL_ARGS[@]}"
fi

if [[ ${#VIRTUAL_MONITORS[@]} -eq 0 ]]; then
    VIRTUAL_MONITORS=("1920x1080")
fi

if [[ -n "$LOG_DEST" ]]; then
    mkdir -p "$(dirname "$LOG_DEST")"
    LOG_DEST="$(cd "$(dirname "$LOG_DEST")" && pwd)/$(basename "$LOG_DEST")"
fi

ROOT="$(mktemp -d -t coppy-shell.XXXXXX)"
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

check_surviving_isolated_bus_children() {
    local marker="XDG_RUNTIME_DIR=$ROOT/run"
    local pid comm survived=0
    for env_file in /proc/[0-9]*/environ; do
        [[ -r "$env_file" ]] || continue
        pid="${env_file#/proc/}"
        pid="${pid%/environ}"
        [[ "$pid" == "$$" ]] && continue
        if { tr '\0' '\n' <"$env_file"; } 2>/dev/null | grep -Fxq "$marker"; then
            comm="$(cat "/proc/$pid/comm" 2>/dev/null || echo "unknown")"
            echo "headless-shell: process $pid ($comm) survived teardown" >&2
            survived=1
        fi
    done
    return "$survived"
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
    if ! check_surviving_isolated_bus_children; then
        code=125
    fi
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

# Resolved with the user's HOME: under the throwaway one rustup finds no toolchain and downloads
# one on every run, which loaded the machine enough to flake check-popup's drag (TASK-2.4.1).
TARGET_DEBUG_DIR="${COPPY_TARGET_DIR:-$("$REPO_ROOT/scripts/target-dir.sh")}/debug"
export HOME="$ROOT/home"
export XDG_DATA_HOME="$ROOT/data"
export XDG_CONFIG_HOME="$ROOT/config"
export XDG_CACHE_HOME="$ROOT/cache"
export XDG_STATE_HOME="$ROOT/state"
export XDG_RUNTIME_DIR="$ROOT/run"
unset DBUS_SESSION_BUS_ADDRESS WAYLAND_DISPLAY DISPLAY
# An installed package's /usr/share service file would start the installed app on this bus; this one,
# earlier in the search order, fails at once as a machine without the package does (DR-53).
mkdir -p "$XDG_DATA_HOME/dbus-1/services"
printf '[D-BUS Service]\nName=io.github.smlblr.Coppy\nExec=/bin/false\n' >"$XDG_DATA_HOME/dbus-1/services/io.github.smlblr.Coppy.service"

# An installed package's extension under /usr/share/gnome-shell/extensions is found by the shell too, and E10's
# "not installed" then reads "disabled". A copy of the system data dir without that one extension takes
# its place in the inner session's XDG_DATA_DIRS (the bus's own service search is the shadow above).
if [[ -d /usr/share/gnome-shell/extensions/coppy@smlblr.github.io ]]; then
    farm="$ROOT/sysdata"
    mkdir -p "$farm/gnome-shell/extensions"
    for entry in /usr/share/*; do
        [[ "${entry##*/}" == gnome-shell ]] || ln -s "$entry" "$farm/${entry##*/}"
    done
    for entry in /usr/share/gnome-shell/*; do
        [[ "${entry##*/}" == extensions ]] || ln -s "$entry" "$farm/gnome-shell/${entry##*/}"
    done
    for entry in /usr/share/gnome-shell/extensions/*; do
        [[ "${entry##*/}" == coppy@* ]] || ln -s "$entry" "$farm/gnome-shell/extensions/${entry##*/}"
    done
    dirs=""
    IFS=: read -ra parts <<<"${XDG_DATA_DIRS:-/usr/local/share:/usr/share}"
    for part in "${parts[@]}"; do
        [[ "${part%/}" == /usr/share ]] && part="$farm"
        dirs="${dirs:+$dirs:}$part"
    done
    export COPPY_SYSTEM_DATA_DIRS="$dirs"
fi

export COPPY_REPO_ROOT="$REPO_ROOT"
export COPPY_UUID="$UUID"
export COPPY_WAYLAND_SOCKET="$WAYLAND_SOCKET"
export COPPY_NO_EXTENSION="$NO_EXTENSION"
export COPPY_SHELL_LOG="$SHELL_LOG"
export COPPY_PID_FILE="$PID_FILE"
export COPPY_DEBUG_TIMING="${COPPY_DEBUG_TIMING:-}"

# Install every enabled extension here, outside the session: no bus is needed, and doing it in the
# outer script keeps the inner script free of `--source` plumbing (TASK-0.3.2).
ENABLED_UUIDS=()
if [[ "$NO_EXTENSION" -eq 0 ]]; then
    "$REPO_ROOT/scripts/install-extension.sh" --data-dir "$XDG_DATA_HOME" >/dev/null
    ENABLED_UUIDS+=("$UUID")
fi
if [[ "$INSTALL_DISABLED" -eq 1 ]]; then
    "$REPO_ROOT/scripts/install-extension.sh" --data-dir "$XDG_DATA_HOME" >/dev/null
fi
if [[ -n "$EXTENSION_SOURCE" ]]; then
    "$REPO_ROOT/scripts/install-extension.sh" --source "$EXTENSION_SOURCE" --data-dir "$XDG_DATA_HOME" >/dev/null
    ENABLED_UUIDS+=("$(jq -r .uuid "$EXTENSION_SOURCE/metadata.json")")
fi
if [[ "$NO_DESKTOP_ENTRY" -eq 0 && -f "$REPO_ROOT/crates/app/data/io.github.smlblr.Coppy.desktop" ]]; then
    mkdir -p "$XDG_DATA_HOME/applications"
    # GLib drops an entry whose program is missing, and the shipped one names /usr/bin/coppy (C-113).
    sed "s#^Exec=.*#Exec=$TARGET_DEBUG_DIR/coppy#" "$REPO_ROOT/crates/app/data/io.github.smlblr.Coppy.desktop" \
        >"$XDG_DATA_HOME/applications/io.github.smlblr.Coppy.desktop"
elif [[ "$NO_DESKTOP_ENTRY" -eq 1 ]]; then
    # An installed package's entry in /usr/share would name the app; a hidden one earlier in the
    # search order counts as no entry, as on a machine without the package (DR-53).
    mkdir -p "$XDG_DATA_HOME/applications"
    printf '[Desktop Entry]\nType=Application\nName=Coppy\nExec=/bin/false\nHidden=true\n' \
        >"$XDG_DATA_HOME/applications/io.github.smlblr.Coppy.desktop"
fi
for uuid in "${EXTENSIONS[@]}"; do
    source_dir="$REPO_ROOT/gnome-extension/$uuid"
    [[ -d "$source_dir" ]] || source_dir="$REPO_ROOT/spikes/gnome-extension/$uuid"
    [[ -d "$source_dir" ]] || source_dir="$REPO_ROOT/tests/support/$uuid"
    if [[ ! -f "$source_dir/metadata.json" ]]; then
        echo "headless-shell: no extension source for $uuid" >&2
        exit 125
    fi
    "$REPO_ROOT/scripts/install-extension.sh" --source "$source_dir" --data-dir "$XDG_DATA_HOME" >/dev/null
    ENABLED_UUIDS+=("$uuid")
done
enabled_extensions=""
for uuid in "${ENABLED_UUIDS[@]}"; do
    enabled_extensions="${enabled_extensions:+$enabled_extensions, }'$uuid'"
done
export COPPY_ENABLED_EXTENSIONS="[$enabled_extensions]"
export COPPY_VIRTUAL_MONITORS="${VIRTUAL_MONITORS[*]}"
export COPPY_X11="$X11"
export COPPY_READY_NAME="$READY_NAME_OVERRIDE"

FORCE_ANIMATIONS=""
if [[ -n "${COPPY_IN_CONTAINER:-}" && "$(gnome-shell --version | awk '{split($3, v, "."); print v[1]}')" -ge 50 ]]; then
    FORCE_ANIMATIONS=1
fi

exec 3>&1 4>&2
set +e
# The inner session starts from an environment allow-list (TASK-0.3.1, Phase-0.2 carry-over):
# SSH_AUTH_SOCK, GNOME_KEYRING_CONTROL, AT_SPI_BUS_ADDRESS and the like must not reach the
# isolated shell or the test command. Only PATH, HOME, LANG, XDG_* and the harness' own
# COPPY_* contract cross the boundary.
env -i \
    PATH="$TARGET_DEBUG_DIR:$PATH" \
    HOME="$HOME" \
    LANG="${LANG:-C.UTF-8}" \
    XDG_DATA_HOME="$XDG_DATA_HOME" \
    XDG_CONFIG_HOME="$XDG_CONFIG_HOME" \
    XDG_CACHE_HOME="$XDG_CACHE_HOME" \
    XDG_STATE_HOME="$XDG_STATE_HOME" \
    XDG_RUNTIME_DIR="$XDG_RUNTIME_DIR" \
    XDG_CURRENT_DESKTOP="${XDG_CURRENT_DESKTOP:-GNOME}" \
    ${COPPY_SYSTEM_DATA_DIRS:+XDG_DATA_DIRS="$COPPY_SYSTEM_DATA_DIRS"} \
    COPPY_REPO_ROOT="$COPPY_REPO_ROOT" \
    COPPY_EVIDENCE_ROOT="${COPPY_EVIDENCE_ROOT:-$COPPY_REPO_ROOT/target/evidence}" \
    COPPY_UUID="$COPPY_UUID" \
    COPPY_WAYLAND_SOCKET="$COPPY_WAYLAND_SOCKET" \
    COPPY_NO_EXTENSION="$COPPY_NO_EXTENSION" \
    COPPY_SHELL_LOG="$COPPY_SHELL_LOG" \
    COPPY_PID_FILE="$COPPY_PID_FILE" \
    COPPY_ENABLED_EXTENSIONS="$COPPY_ENABLED_EXTENSIONS" \
    COPPY_VIRTUAL_MONITORS="$COPPY_VIRTUAL_MONITORS" \
    COPPY_X11="$COPPY_X11" \
    COPPY_READY_NAME="$COPPY_READY_NAME" \
    COPPY_DEBUG_TIMING="$COPPY_DEBUG_TIMING" \
    COPPY_UI_STEPS="${COPPY_UI_STEPS:-}" \
    ${COPPY_UI_ARCHIVE:+COPPY_UI_ARCHIVE="$COPPY_UI_ARCHIVE"} \
    COPPY_SHELL_MAJOR="$(gnome-shell --version | awk '{split($3, v, "."); print v[1]}')" \
    COPPY_TARGET_DIR="${COPPY_TARGET_DIR:-}" \
    COPPY_FORCE_ANIMATIONS="$FORCE_ANIMATIONS" \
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
trap "echo \"headless-shell: setup failed at line \$LINENO; last 40 log lines:\" >&4; tail -n 40 \"\$COPPY_SHELL_LOG\" >&4 || true; exit 125" ERR

gsettings set org.gnome.shell disable-user-extensions false
gsettings set org.gnome.shell enabled-extensions "$COPPY_ENABLED_EXTENSIONS"
gsettings set org.gnome.shell welcome-dialog-last-shown-version "999"
# A headless shell has no pointer, so the default click-to-focus mode leaves every window
# unfocused; sloppy focus is what makes a scripted check (S3) able to address a window at all.
gsettings set org.gnome.desktop.wm.preferences focus-mode "sloppy"

monitor_args=()
for monitor in $COPPY_VIRTUAL_MONITORS; do
    monitor_args+=(--virtual-monitor "$monitor")
done

x11_args=(--no-x11)
if [[ "$COPPY_X11" -eq 1 ]]; then
    x11_args=()
fi

# A container has no GPU and the shell then turns animations off, so the panel slide-in would never run;
# 46 and 48 have no slide-in to show (C-080).
animation_args=()
if [[ -n "$COPPY_FORCE_ANIMATIONS" ]]; then
    animation_args=(--force-animations)
fi

gnome-shell --headless --wayland "${x11_args[@]}" "${animation_args[@]}" "${monitor_args[@]}" --wayland-display "$COPPY_WAYLAND_SOCKET" >>"$COPPY_SHELL_LOG" 2>&1 3>&- 4>&- &
SHELL_PID=$!
echo "$SHELL_PID" > "$COPPY_PID_FILE"

if [[ -n "$COPPY_READY_NAME" ]]; then
    READY_NAME="$COPPY_READY_NAME"
elif [[ "$COPPY_NO_EXTENSION" -eq 1 ]]; then
    READY_NAME="org.gnome.Shell"
else
    READY_NAME="io.github.smlblr.Coppy.GnomeBridge"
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
    if [[ "$COPPY_NO_EXTENSION" -eq 0 ]] && grep -Eq "JS ERROR.*$COPPY_UUID|$COPPY_UUID.*JS ERROR|Extension $COPPY_UUID: Error:" "$COPPY_SHELL_LOG" 2>/dev/null; then
        sleep 0.2
        break
    fi
    sleep 0.2
done

if [[ "$READY" -ne 1 ]]; then
    echo "headless-shell: timed out waiting for $READY_NAME; last 40 log lines:" >&4
    tail -n 40 "$COPPY_SHELL_LOG" >&4 || true
    exit 125
fi

# The harness waits for the product extension above; the test source owns its own name a beat later,
# and a container is slow enough to lose that race (TASK-4.3.3).
if [[ "$COPPY_ENABLED_EXTENSIONS" == *coppy-test-source@* ]]; then
    gdbus wait --session --timeout 20 io.github.smlblr.CoppyTestSource || {
        echo "headless-shell: the test source never owned its name" >&4
        exit 125
    }
fi
export WAYLAND_DISPLAY="$COPPY_WAYLAND_SOCKET"
if [[ "$COPPY_X11" -eq 1 ]]; then
    detected_display="$(grep -oP "Using public X11 display \K:[0-9]+" "$COPPY_SHELL_LOG" | tail -1 || true)"
    if [[ -z "$detected_display" ]]; then
        echo "headless-shell: failed to detect public X11 display from shell log" >&4
        exit 125
    fi
    export DISPLAY="$detected_display"
    export XAUTHORITY="$(ls "$XDG_RUNTIME_DIR"/.mutter-Xwaylandauth.* 2>/dev/null | head -1 || true)"
fi
# Services the bus starts (the extensions service, GTK) need the display too; the 50 shell tells the bus
# itself and its run stays as it was, 46 and 48 tell gnome-session, which a headless run has not (TASK-4.3.1).
if [[ "$(gnome-shell --version | awk "{split(\$3, v, \".\"); print v[1]}")" -lt 50 ]]; then
    activation_env="{\"WAYLAND_DISPLAY\": \"$WAYLAND_DISPLAY\""
    if [[ -n "${DISPLAY:-}" ]]; then
        activation_env+=", \"DISPLAY\": \"$DISPLAY\""
    fi
    gdbus call --session --dest org.freedesktop.DBus --object-path /org/freedesktop/DBus \
        --method org.freedesktop.DBus.UpdateActivationEnvironment "$activation_env}" >/dev/null
fi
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
