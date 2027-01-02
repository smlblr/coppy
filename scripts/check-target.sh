#!/usr/bin/env bash
# The headless app checks for one target, in the order of TASK-4.3.3 (cheapest first), each with its exit
# code and duration, written to <dir>/result.md; stops at the first failure.
#   check-target.sh ubuntu-24.04|debian-13|ubuntu-26.10|host <result-dir> [step...]   steps: extension capture-bridge
#   popup-bridge popup activation e1-e5-e9 e-rest e-loop (default: all).
# `e-loop` (e2 e3 e4 e7 roundtrip) is recorded, not enforced, on 46 and 48: a headless seat there gives no
# window keyboard focus, so the app cannot set the clipboard through GDK (C-072, MC-70).
set -euo pipefail
source "$(dirname "$(realpath "${BASH_SOURCE[0]}")")/target-exec.sh"; coppy_desktop_gate gnome-only "its steps are the GNOME checks; KDE steps join as their checks gain a KDE branch"
REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
target="${1:?usage: $0 ubuntu-24.04|debian-13|ubuntu-26.10|host <result-dir> [step...]}"
out="${2:?result dir}"
shift 2
mkdir -p "$out"
steps=("$@")
[[ ${#steps[@]} -gt 0 ]] || steps=(extension capture-bridge popup-bridge popup activation e1-e5-e9 e-rest e-loop)

if [[ "$target" == host ]]; then
    unset COPPY_TARGET
    image_id=host
    shell_version="$(gnome-shell --version)"
else
    export COPPY_TARGET="$target"
    coppy_ensure_test_image "$REPO_ROOT"
    image_id="$(docker image inspect --format '{{.Id}}' "coppy-test:$target")"
    shell_version="$(COPPY_TARGET="$target" "$REPO_ROOT/scripts/headless-shell.sh" --no-extension -- gnome-shell --version 2>/dev/null | tail -n 1)"
fi

command_for() {
    case "$1" in
        extension) echo "scripts/check-extension.sh" ;;
        capture-bridge) echo "scripts/check-capture-bridge.sh" ;;
        popup-bridge) echo "scripts/check-popup-bridge.sh" ;;
        popup) echo "scripts/check-popup.sh" ;;
        activation) echo "scripts/check-activation.sh" ;;
        e1-e5-e9) echo "tests/e2e/run.sh e1 e5 e9" ;;
        e-rest) if [[ "$target" == host ]]; then echo "tests/e2e/run.sh e2 e3 e4 e7 e8 e10 cli roundtrip"; else echo "tests/e2e/run.sh e8 e10 cli"; fi ;;
        e-loop) if [[ "$target" == host ]]; then echo "true"; else echo "tests/e2e/run.sh e2 e3 e4 e7 roundtrip"; fi ;;
        *) echo "unknown step $1" >&2; return 1 ;;
    esac
}

result="$out/result.md"
if [[ ! -s "$result" ]]; then
    {
        echo "# Checks on $target"
        echo
        echo "- Commit: \`$(git -C "$REPO_ROOT" rev-parse --short HEAD)\` (code repo; the working tree may carry uncommitted edits: \`$(git -C "$REPO_ROOT" status --short | wc -l)\` paths)"
        echo "- Image: \`$image_id\`"
        echo "- Shell: $shell_version"
        echo "- Date: $(date -Is)"
        echo
        echo "| Step | Command | Exit | Duration | Load (1 min) at the end |"
        echo "|---|---|---|---|---|"
    } >"$result"
fi
status=0
for step in "${steps[@]}"; do
    cmd="$(command_for "$step")"
    start=$SECONDS
    set +e
    (cd "$REPO_ROOT" && $cmd) >"$out/$step.log" 2>&1
    code=$?
    set -e
    shown="$code"
    if [[ "$step" == e-loop && "$code" -ne 0 && ("$target" == ubuntu-24.04 || "$target" == debian-13) ]]; then
        shown="$code — degraded, C-072 (not enforced)"
        code=0
    fi
    printf '| %s | `%s` | %s | %s s | %s |\n' "$step" "$cmd" "$shown" "$((SECONDS - start))" "$(cut -d' ' -f1 /proc/loadavg)" >>"$result"
    echo "$step: exit $shown ($((SECONDS - start)) s)"
    if [[ "$code" -ne 0 ]]; then
        status="$code"
        break
    fi
done
exit "$status"
