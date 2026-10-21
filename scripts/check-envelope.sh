#!/usr/bin/env bash
# The UI envelope (AGENTS.md, M2 exit gate item 11): the SCR-01..04 display suite once per
# envelope point, each in its own isolated headless shell, frames at the monitor's scale in
# verification-archive/<date>_M2/envelope/<point>/. Prints one result line per point.
#   check-envelope.sh [point...]   points: 1366x768 1.25x 2x text-1.5 floor-200 (default: all)
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
WORKSPACE_ROOT="$(cd "$REPO_ROOT/../.." && pwd)"
EVIDENCE="$WORKSPACE_ROOT/verification-archive/$(date +%Y-%m-%d)_M2/envelope"

cd "$REPO_ROOT"
TARGET_DIR="$("$SCRIPT_DIR/target-dir.sh")"
export CARGO_TARGET_DIR="$TARGET_DIR"
TEST_BIN="$(cargo test -p linuxxy --bin linuxxy --no-run --message-format=json | jq -r 'select(.profile.test == true) | .executable' | grep -v '^null$' | tail -n 1)"
[[ -x "$TEST_BIN" ]] || { echo "check-envelope: no test binary" >&2; exit 1; }
SCHEMA_DIR="$(dirname "$(find -L "$TARGET_DIR" -path '*linuxxy-*/out/schemas/gschemas.compiled' | head -1)")"

POINTS=("$@")
[[ ${#POINTS[@]} -gt 0 ]] || POINTS=(1366x768 1.25x 2x text-1.5 floor-200)

INNER="$(mktemp -t check-envelope-inner.XXXXXX.sh)"
trap 'rm -f "$INNER"' EXIT
cat >"$INNER" <<'INNER_EOF'
#!/usr/bin/env bash
set -euo pipefail
TEST_BIN="$1" SCALE="$3" TEXT="$4" SIZE="$5" OUT="$6" SCALE_JS="$7"
export GSETTINGS_SCHEMA_DIR="$2"
if [[ "$SCALE" != 1 ]]; then
    gjs -m "$SCALE_JS" 0 "$SCALE" >/dev/null
    sleep 1
fi
gsettings set org.gnome.desktop.interface text-scaling-factor "$TEXT"
[[ -n "$SIZE" ]] && gsettings set io.github.smlblr.Linuxxy window-size "$SIZE"
# A pointer left over the new window selects the row under it (hover selection, §5.10).
gdbus call --session --dest io.github.smlblr.LinuxxyTestSource --object-path /io/github/smlblr/LinuxxyTestSource \
    --method io.github.smlblr.LinuxxyTestSource1.WarpPointer 1 1 >/dev/null
LINUXXY_UI_ARCHIVE="$OUT" "$TEST_BIN" --ignored popup_ui --test-threads=1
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
    "$SCRIPT_DIR/headless-shell.sh" --extension linuxxy-test-source@smlblr.github.io --virtual-monitor "$monitor" -- \
        "$INNER" "$TEST_BIN" "$SCHEMA_DIR" "$scale" "$text" "$size" "$out" "$REPO_ROOT/tests/support/monitor-scale.js" \
        >"$out/suite.log" 2>&1 || code=$?
    frames="$(find "$out" -name '*.png' | wc -l)"
    echo "envelope $point: monitor $monitor scale $scale text $text${size:+ window-size $size}: exit $code, $frames frames → $out"
    [[ "$code" -eq 0 ]] || failed=1
done
exit "$failed"
