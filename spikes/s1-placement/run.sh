#!/usr/bin/env bash
# Spike S1 headless runs (TASK-0.3.2): 4 placement moments x 3 pointer targets = 12 runs, each a
# fresh app start, inside one isolated headless GNOME Shell with the product and spike extensions
# enabled. Exits 0 when all 12 runs produced a measurement line (pass or fail), 1 otherwise.
#
# Run from the workspace root:
#   python3 .agents/scripts/bounded.py -- project-code/linuxxy/spikes/s1-placement/run.sh [OUT_DIR]
set -euo pipefail

SPIKE_DIR="$(cd "$(dirname "$0")" && pwd)"
REPO_ROOT="$(cd "$SPIKE_DIR/../.." && pwd)"
WORKSPACE_ROOT="$(cd "$REPO_ROOT/../.." && pwd)"
DATE="$(date +%F)"
OUT_DIR="${1:-$WORKSPACE_ROOT/verification-archive/${DATE}_TASK-0.3.2}"
mkdir -p "$OUT_DIR"

cd "$REPO_ROOT"
cargo build -p linuxxy

cat >"$OUT_DIR/inner.sh" <<'INNER'
set -uo pipefail

OUT_DIR="$1"
SPIKE_DEST="io.github.smlblr.LinuxxySpike"
SPIKE_OBJ="/io/github/smlblr/LinuxxySpike"
SPIKE_IFACE="io.github.smlblr.LinuxxySpike"
APP_BIN="$LINUXXY_REPO_ROOT/target/debug/linuxxy"
SHELL_LOG="$LINUXXY_SHELL_LOG"
RAW_LOG="$OUT_DIR/headless-s1-raw.log"
RESULTS="$OUT_DIR/headless-s1-results.md"
DATE="$(date +%F)"
APP_PID=""

cleanup() {
    if [[ -n "$APP_PID" ]] && kill -0 "$APP_PID" 2>/dev/null; then
        kill -TERM "$APP_PID" 2>/dev/null || true
        wait "$APP_PID" 2>/dev/null || true
    fi
}
trap cleanup EXIT

call() {
    gdbus call --session --dest "$SPIKE_DEST" --object-path "$SPIKE_OBJ" \
        --method "$SPIKE_IFACE.$1" "${@:2}"
}

: >"$RAW_LOG"

# The spike reports the real monitor layout; the pointer positions below are derived from it, not
# from the harness flags.
layout="$(call S1Monitors)"
echo "layout: $layout" >>"$RAW_LOG"

primary="$(sed -E 's/.*primary=([0-9]+).*/\1/' <<<"$layout")"
monitors_csv="${layout##*monitors=}"
declare -A MX MY MW MH
IFS=';' read -ra entries <<<"$monitors_csv"
for entry in "${entries[@]}"; do
    index="${entry%%:*}"
    IFS=',' read -r gx gy gw gh _scale <<<"${entry#*:}"
    MX[$index]="$gx"
    MY[$index]="$gy"
    MW[$index]="$gw"
    MH[$index]="$gh"
done

p_centre="$((MX[$primary] + MW[$primary] / 2)),$((MY[$primary] + MH[$primary] / 2))"
p_corner="$((MX[$primary] + MW[$primary] - 10)),$((MY[$primary] + MH[$primary] - 10))"
other=""
for index in "${!MX[@]}"; do
    [[ "$index" == "$primary" ]] || other="$index"
done
if [[ -n "$other" ]]; then
    p_second="$((MX[$other] + MW[$other] / 2)),$((MY[$other] + MH[$other] / 2))"
else
    p_second="$((MX[$primary] + 40)),$((MY[$primary] + 40))"
fi

MOMENTS=(window-created shown first-frame later)
TARGETS=("centre:$p_centre" "corner:$p_corner" "second:$p_second")

rows=""
measured=0

for moment in "${MOMENTS[@]}"; do
    for target in "${TARGETS[@]}"; do
        label="${target%%:*}"
        coords="${target#*:}"
        px="${coords%%,*}"
        py="${coords##*,}"
        before="$(grep -c 's1 moment=' "$SHELL_LOG" || true)"

        if ! call S1Arm "$moment" "$px" "$py" >/dev/null 2>&1; then
            echo "$moment/$label pointer=$px,$py arm failed" >>"$RAW_LOG"
            rows+="| $moment | $label (pointer $px,$py) | arm failed | — | FAIL |"$'\n'
            continue
        fi

        RUST_LOG=info "$APP_BIN" >"$OUT_DIR/app-$moment-$label.log" 2>&1 &
        APP_PID=$!
        line=""
        for _ in $(seq 1 150); do
            now="$(grep -c 's1 moment=' "$SHELL_LOG" || true)"
            if [[ "$now" -gt "$before" ]]; then
                line="$(grep 's1 moment=' "$SHELL_LOG" | tail -n 1)"
                break
            fi
            sleep 0.1
        done
        call S1Disarm >/dev/null 2>&1 || true
        kill -TERM "$APP_PID" 2>/dev/null || true
        wait "$APP_PID" 2>/dev/null || true
        APP_PID=""
        sleep 0.5

        grep -E 's1 (moment|context|arm|window|pointer|error)' "$SHELL_LOG" | tail -n 4 >>"$RAW_LOG"

        if [[ -z "$line" ]]; then
            rows+="| $moment | $label (pointer $px,$py) | no measurement | — | FAIL |"$'\n'
            continue
        fi

        tgt="$(sed -E 's/.* target=([^ ]+).*/\1/' <<<"$line")"
        ff="$(sed -E 's/.* first_frame=([^ ]+).*/\1/' <<<"$line")"
        lt="$(sed -E 's/.* later=([^ ]+).*/\1/' <<<"$line")"
        verdict="FAIL"
        if [[ "$ff" != none && "$tgt" != none ]]; then
            tx="${tgt%%,*}"; ty="${tgt##*,}"
            fx="${ff%%,*}"; fy="${ff##*,}"
            if ((tx - fx <= 1 && fx - tx <= 1 && ty - fy <= 1 && fy - ty <= 1)); then
                verdict="pass"
            fi
        fi
        measured=$((measured + 1))
        rows+="| $moment | $tgt (pointer $px,$py) | $ff | $lt | $verdict |"$'\n'
        echo "run $moment/$label pointer=$px,$py target=$tgt first_frame=$ff later=$lt -> $verdict"
    done
done

cat >"$RESULTS" <<EOF
# Spike S1 — headless results (TASK-0.3.2)

Question (PROJECT-PLAN §2.5): *Can the extension move the app's own popup window with
\`Meta.Window.move_frame\` on Wayland, and at which signal (\`shown\`, first frame) without a visible
jump?* Twelve runs — 4 candidate moments x 3 pointer targets, each a fresh app start — in one
isolated headless GNOME Shell 50.1 with \`linuxxy-spike@smlblr.github.io\` beside the product
extension. A run **passes** when the frame rect at the actor's first painted frame already equals
the placed target (±1 logical px): only then is there nothing to see.

- Command: \`python3 .agents/scripts/bounded.py -- project-code/linuxxy/spikes/s1-placement/run.sh\`
- Raw logs: \`headless-s1-shell.log\` (gnome-shell + extension output), \`headless-s1-raw.log\` (per run).
- Date: $DATE
- Meaning of *later*: the frame rect one \`Meta.LaterType.BEFORE_REDRAW\` after the first frame.

## Outcome

_To be written after inspecting the table below (TASK-0.3.2): A, B or C, the Mutter API and signal
used, the evidence paths, and what M2's placement task must implement._

## Headless runs

| Moment | Target (pointer) | First frame rect | One redraw later | Verdict |
|---|---|---|---|---|
$rows

Measured runs: $measured of 12.
EOF

echo "s1: $measured of 12 runs measured; results in $RESULTS"
[[ "$measured" -eq 12 ]]
INNER

"$REPO_ROOT/scripts/headless-shell.sh" \
    --log "$OUT_DIR/headless-s1-shell.log" \
    --extension linuxxy-spike@smlblr.github.io \
    --virtual-monitor 1920x1080 --virtual-monitor 2560x1440 \
    -- bash "$OUT_DIR/inner.sh" "$OUT_DIR"
