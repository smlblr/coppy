#!/usr/bin/env bash
# The UI envelope (AGENTS.md, M2 exit gate item 11): the SCR-01..04 display suite once per
# envelope point, each in its own isolated headless shell, frames at the monitor's scale in
# $COPPY_EVIDENCE_ROOT/<date>_M2/envelope/<point>/. Prints one result line per point.
#   check-envelope.sh [--target ubuntu-24.04|debian-13|ubuntu-26.10] [--evidence DIR] [--locale CODE] [point...]   points: 1366x768 1.25x 2x text-1.5 floor-200 (default: all)
# `--locale de|tr|ar|…` runs `popup_locale_screens` (SCR-01..11 in that language, TASK-3.4.3) instead of
# the English suite, with LANG/LC_ALL on a generated UTF-8 locale (gettext ignores LANGUAGE under C),
# LANGUAGE=CODE and the built catalogues; frames go to <date>_TASK-3.4.3/envelope/<code>/<point>/.
set -euo pipefail
EVIDENCE_OVERRIDE=""
ARGS=()
while [[ $# -gt 0 ]]; do
    case "$1" in
        # The suite runs in that target's container (TASK-4.3.4); --evidence replaces the dated M2 folder.
        --target) export COPPY_TARGET="${2:?--target needs a target}"; shift 2 ;;
        --evidence) EVIDENCE_OVERRIDE="${2:?--evidence needs a folder}"; shift 2 ;;
        *) ARGS+=("$1"); shift ;;
    esac
done
set -- ${ARGS[@]+"${ARGS[@]}"}
if [[ -n "$EVIDENCE_OVERRIDE" ]]; then
    set -- --evidence "$EVIDENCE_OVERRIDE" "$@"
fi
source "$(dirname "$(realpath "${BASH_SOURCE[0]}")")/target-exec.sh"; coppy_desktop_gate gnome-only "the popup's envelope on KWin comes with the KDE popup (Phase-5.2)"; coppy_reexec_in_target "$(realpath "$0")" "$@"
# Inside the container (or without a target) the --evidence pair is read again here.
if [[ "${1:-}" == --evidence ]]; then
    EVIDENCE_OVERRIDE="$2"
    shift 2
fi

LOCALE_CODE=""
POINT_ARGS=()
while [[ $# -gt 0 ]]; do
    case "$1" in
        --locale)
            LOCALE_CODE="${2:?--locale needs a code}"; shift 2
            [[ "$LOCALE_CODE" =~ ^[a-z]{2,3}(_[A-Z]{2})?$ ]] || { echo "check-envelope: bad locale code $LOCALE_CODE" >&2; exit 2; } ;;
        *) POINT_ARGS+=("$1"); shift ;;
    esac
done
set -- ${POINT_ARGS[@]+"${POINT_ARGS[@]}"}

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
source "$REPO_ROOT/scripts/local-env.sh"
EVIDENCE="$COPPY_EVIDENCE_ROOT/$(date +%Y-%m-%d)_M2/envelope"
FILTER=popup_ui
LOCALE_DIR=""
if [[ -n "$LOCALE_CODE" ]]; then
    EVIDENCE="$COPPY_EVIDENCE_ROOT/$(date +%Y-%m-%d)_TASK-3.4.3/envelope/$LOCALE_CODE"
    FILTER=popup_locale_screens
fi

[[ -z "$EVIDENCE_OVERRIDE" ]] || EVIDENCE="$EVIDENCE_OVERRIDE"

cd "$REPO_ROOT"
[[ -z "$LOCALE_CODE" ]] || LOCALE_DIR="$("$SCRIPT_DIR/i18n/build.sh" | tail -n 1)"
TARGET_DIR="$("$SCRIPT_DIR/target-dir.sh")"
export CARGO_TARGET_DIR="$TARGET_DIR"
TEST_BIN="$(cargo test ${COPPY_APP_FEATURES:-} -p coppy --bin coppy --no-run --message-format=json | jq -r 'select(.profile.test == true) | .executable' | grep -v '^null$' | tail -n 1)"
[[ -x "$TEST_BIN" ]] || { echo "check-envelope: no test binary" >&2; exit 1; }
SCHEMA_DIR="$(dirname "$(find -L "$TARGET_DIR" -path '*coppy-*/out/schemas/gschemas.compiled' | head -1)")"

POINTS=("$@")
[[ ${#POINTS[@]} -gt 0 ]] || POINTS=(1366x768 1.25x 2x text-1.5 floor-200)

INNER="$(mktemp -t check-envelope-inner.XXXXXX.sh)"
trap 'rm -f "$INNER"' EXIT
cat >"$INNER" <<'INNER_EOF'
#!/usr/bin/env bash
set -euo pipefail
TEST_BIN="$1" SCALE="$3" TEXT="$4" SIZE="$5" OUT="$6" SCALE_JS="$7" FILTER="$8" LOCALE_CODE="$9" LOCALE_DIR="${10}"
export GSETTINGS_SCHEMA_DIR="$2"
if [[ -n "$LOCALE_CODE" ]]; then
    export LANG=en_US.UTF-8 LC_ALL=en_US.UTF-8 LANGUAGE="$LOCALE_CODE" COPPY_LOCALEDIR="$LOCALE_DIR"
fi
if [[ "$SCALE" != 1 ]]; then
    gjs -m "$SCALE_JS" 0 "$SCALE" >/dev/null
    sleep 1
fi
gsettings set org.gnome.desktop.interface text-scaling-factor "$TEXT"
[[ -n "$SIZE" ]] && gsettings set io.github.smlblr.Coppy window-size "$SIZE"
# The harness waits for the product extension; the test source owns its name a beat later (seen in the containers).
gdbus wait --session --timeout 10 io.github.smlblr.CoppyTestSource
# A pointer left over the new window selects the row under it (hover selection, §5.10).
gdbus call --session --dest io.github.smlblr.CoppyTestSource --object-path /io/github/smlblr/CoppyTestSource \
    --method io.github.smlblr.CoppyTestSource1.WarpPointer 1 1 >/dev/null
COPPY_UI_ARCHIVE="$OUT" "$TEST_BIN" --ignored "$FILTER" --test-threads=1 ${LOCALE_CODE:+--nocapture}
INNER_EOF
chmod +x "$INNER"

failed=0
for point in "${POINTS[@]}"; do
    monitor=1920x1080 scale=1 text=1.0 size=""
    case "$point" in
        1366x768) monitor=1366x768 ;;
        1.25x) scale=1.25 ;;
        2x) monitor=3840x2160 scale=2 ;;
        text-1.5) monitor=1366x768 text=1.5 ;;
        floor-200) size="(200, 800)" ;;
        *) echo "check-envelope: unknown point $point" >&2; exit 2 ;;
    esac
    out="$EVIDENCE/$point"
    rm -rf "$out" && mkdir -p "$out"
    code=0
    "$SCRIPT_DIR/headless-shell.sh" --extension coppy-test-source@smlblr.github.io --virtual-monitor "$monitor" -- \
        "$INNER" "$TEST_BIN" "$SCHEMA_DIR" "$scale" "$text" "$size" "$out" "$REPO_ROOT/tests/support/monitor-scale.js" \
        "$FILTER" "$LOCALE_CODE" "$LOCALE_DIR" \
        >"$out/suite.log" 2>&1 || code=$?
    frames="$(find "$out" -name '*.png' | wc -l)"
    echo "envelope $point: monitor $monitor scale $scale text $text${size:+ window-size $size}: exit $code, $frames frames → $out"
    [[ "$code" -eq 0 ]] || failed=1
    [[ "$frames" -gt 0 ]] || { echo "check-envelope: $point produced no frames (is the test filter still named $FILTER?)" >&2; failed=1; }
done
exit "$failed"
