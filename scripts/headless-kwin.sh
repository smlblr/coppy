#!/usr/bin/env bash
# Run a command inside a headless KWin (`kwin_wayland --virtual`) in a target's test image (TASK-5.1.2, ADR-024).
#   scripts/headless-kwin.sh --target debian-13|ubuntu-26.04 [--log FILE] -- <command> [args...]
# The command runs as KWin's session command, on its Wayland socket and the bus dbus-run-session made; its
# stdout is the script's, its stderr is replayed after it ends. KWin's own output goes to the log.
# COPPY_KWIN_SIZE=WxH sets the output (1920x1080).
# Exit codes: the command's; 125 when KWin never accepts a client; 2 without --target (this machine has no KWin).
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "$0")/.." && pwd)"
SELF="$REPO_ROOT/scripts/headless-kwin.sh"
USAGE="usage: $0 --target debian-13|ubuntu-26.04 [--log FILE] -- <command> [args...]"
READY_DEADLINE=30

# KWin's session command: wait until a client can connect, run the command, leave its exit code.
if [[ "${1:-}" == --session-command ]]; then
    root="$2"
    mapfile -d '' -t command <"$root/command"
    for ((i = 0; i < READY_DEADLINE * 10; i++)); do
        if wayland-info >/dev/null 2>&1; then
            set +e
            "${command[@]}" 2>"$root/command.err"
            echo $? >"$root/exit"
            exit 0
        fi
        sleep 0.1
    done
    echo "headless-kwin: no client could connect within ${READY_DEADLINE}s" >"$root/command.err"
    echo 125 >"$root/exit"
    exit 0
fi

LOG_DEST=""
ORIGINAL_ARGS=("$@")
while [[ $# -gt 0 ]]; do
    case "$1" in
        --target)
            [[ $# -ge 2 && -n "$2" ]] || { echo "$USAGE" >&2; exit 2; }
            export COPPY_TARGET="$2"
            shift 2
            ;;
        --log)
            [[ $# -ge 2 && -n "$2" ]] || { echo "$USAGE" >&2; exit 2; }
            LOG_DEST="$2"
            shift 2
            ;;
        --)
            shift
            break
            ;;
        *)
            echo "$USAGE" >&2
            exit 2
            ;;
    esac
done
[[ $# -gt 0 ]] || { echo "$USAGE" >&2; exit 2; }

if [[ -z "${COPPY_IN_CONTAINER:-}" ]]; then
    [[ -n "${COPPY_TARGET:-}" ]] || { echo "headless-kwin: needs --target debian-13|ubuntu-26.04: this machine has no KWin" >&2; exit 2; }
    source "$REPO_ROOT/scripts/target-exec.sh"
    [[ -n "$LOG_DEST" ]] || coppy_reexec_in_target "$SELF" "${ORIGINAL_ARGS[@]}"
    # The container sees only the repository and the evidence root: the log is written there, then moved.
    source "$REPO_ROOT/scripts/local-env.sh"
    mkdir -p "$COPPY_EVIDENCE_ROOT"
    mounted_log="$(mktemp "$COPPY_EVIDENCE_ROOT/.headless-kwin.XXXXXX")"
    set +e
    (coppy_reexec_in_target "$SELF" --target "$COPPY_TARGET" --log "$mounted_log" -- "$@")
    code=$?
    set -e
    mkdir -p "$(dirname "$LOG_DEST")"
    mv -f "$mounted_log" "$LOG_DEST"
    exit "$code"
fi
case "${COPPY_TARGET:-}" in
    debian-13 | ubuntu-26.04) ;;
    *) echo "headless-kwin: no KWin test image for '${COPPY_TARGET:-}' (debian-13, ubuntu-26.04)" >&2; exit 2 ;;
esac

if [[ -n "$LOG_DEST" ]]; then
    mkdir -p "$(dirname "$LOG_DEST")"
    LOG_DEST="$(cd "$(dirname "$LOG_DEST")" && pwd)/$(basename "$LOG_DEST")"
fi

ROOT="$(mktemp -d -t coppy-kwin.XXXXXX)"
LOG="$ROOT/kwin.log"
mkdir -m 0700 "$ROOT/run"
mkdir -p "$ROOT/home" "$ROOT/data" "$ROOT/config" "$ROOT/cache"
export XDG_RUNTIME_DIR="$ROOT/run" HOME="$ROOT/home" XDG_DATA_HOME="$ROOT/data" XDG_CONFIG_HOME="$ROOT/config" \
    XDG_CACHE_HOME="$ROOT/cache" XDG_CURRENT_DESKTOP=KDE XDG_SESSION_TYPE=wayland QT_QPA_PLATFORM=wayland LANG=C.UTF-8
unset WAYLAND_DISPLAY DISPLAY

finish() {
    local code=$?
    trap - EXIT
    [[ -f "$ROOT/command.err" ]] && cat "$ROOT/command.err" >&2
    [[ -n "$LOG_DEST" ]] && cp -f "$LOG" "$LOG_DEST" 2>/dev/null
    rm -rf "$ROOT"
    exit "$code"
}
trap finish EXIT

COPPY_KWIN_SIZE="${COPPY_KWIN_SIZE:-1920x1080}"
KWIN=(kwin_wayland --virtual --width "${COPPY_KWIN_SIZE%x*}" --height "${COPPY_KWIN_SIZE#*x}" --no-lockscreen --xwayland --exit-with-session)
{
    echo "== $(kwin_wayland --version 2>/dev/null) in coppy-test:$COPPY_TARGET"
    echo "== command: dbus-run-session -- ${KWIN[*]} <session command> -- $*"
    echo "== environment:"
    env | grep -E '^(XDG_|QT_|LANG=|HOME=|KWIN_)' | sort
    echo "== kwin output:"
} >"$LOG"

# KWin splits its session command itself, so the arguments travel in a file, not through its parser, and so
# does this script: the repository's path may hold a space.
printf '%s\0' "$@" >"$ROOT/command"
cp "$SELF" "$ROOT/session-command"
set +e
dbus-run-session -- "${KWIN[@]}" "bash $ROOT/session-command --session-command $ROOT" 2>>"$LOG"
kwin_code=$?
set -e
if [[ ! -f "$ROOT/exit" ]]; then
    echo "headless-kwin: KWin ended (exit $kwin_code) before the command ran; its log follows" >&2
    tail -n 40 "$LOG" >&2
    exit 125
fi
exit "$(cat "$ROOT/exit")"
