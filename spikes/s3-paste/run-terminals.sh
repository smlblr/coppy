#!/usr/bin/env bash
# Spike S3 headless terminal checks (TASK-0.3.4): Ptyxis and GNOME Terminal, each with
# `ctrl-shift-insert` and `shift-insert`. Headless only; the user's session is never touched.
#
# Run from the workspace root:
#   python3 .agents/scripts/bounded.py -- project-code/linuxxy/spikes/s3-paste/run-terminals.sh [OUT_DIR]
set -euo pipefail

SPIKE_DIR="$(cd "$(dirname "$0")" && pwd)"
REPO_ROOT="$(cd "$SPIKE_DIR/../.." && pwd)"
WORKSPACE_ROOT="$(cd "$REPO_ROOT/../.." && pwd)"
DATE="$(date +%F)"
OUT_DIR="${1:-$WORKSPACE_ROOT/verification-archive/${DATE}_TASK-0.3.4}"
mkdir -p "$OUT_DIR"

cat >"$OUT_DIR/terminals-inner.sh" <<'INNER'
set -uo pipefail

OUT_DIR="$1"
S="io.github.smlblr.LinuxxySpike"
O="/io/github/smlblr/LinuxxySpike"
RESULTS="$OUT_DIR/s3-terminals.md"
DATE="$(date +%F)"
PAYLOAD='s3-spike-payload'
TERM_PID=""

cleanup() {
    if [[ -n "$TERM_PID" ]] && kill -0 "$TERM_PID" 2>/dev/null; then
        kill -TERM "$TERM_PID" 2>/dev/null || true
        wait "$TERM_PID" 2>/dev/null || true
    fi
}
trap cleanup EXIT

spike() { timeout 15 gdbus call --session --dest "$S" --object-path "$O" --method "$S.$1" "${@:2}"; }

run() { # terminal, combo, out-file
    local terminal="$1" combo="$2" out="$3"
    rm -f "$out"
    spike S2SetMemory text/plain "$PAYLOAD" >/dev/null
    if [[ "$terminal" == "ptyxis" ]]; then
        ptyxis -- bash -c "cat > $out" >"$OUT_DIR/$terminal-$combo.log" 2>&1 &
    else
        gnome-terminal -- bash -c "cat > $out" >"$OUT_DIR/$terminal-$combo.log" 2>&1 &
    fi
    TERM_PID=$!

    local focused='s3 focused window=none'
    for _ in $(seq 1 20); do
        focused="$(spike S3Focused 2>&1)"
        [[ "$focused" == *"app_id=org.gnome"* || "$focused" == *"app_id=com.github"* ]] && break
        sleep 0.5
    done
    local windows_before
    windows_before="$(spike S3Windows 2>&1)"

    local sent
    sent="$(spike S3Send "$combo" 2>&1)"
    sleep 1
    spike S3Send return >/dev/null 2>&1
    sleep 1
    spike S3Send ctrl-d >/dev/null 2>&1
    sleep 2
    local windows_after
    windows_after="$(spike S3Windows 2>&1)"

    local content
    content="$(cat "$out" 2>&1 | head -c 200)"
    local keystroke="not-delivered"
    [[ "$windows_after" != *"$windows_before"* || "$windows_after" == 's3 windows=' ]] && keystroke="delivered"

    local shot="$OUT_DIR/s3-$terminal-$combo.png"
    spike S3Screenshot "$shot" >/dev/null 2>&1
    for _ in $(seq 1 20); do
        [[ -f "$shot" ]] && break
        sleep 0.5
    done

    kill -TERM "$TERM_PID" 2>/dev/null || true
    wait "$TERM_PID" 2>/dev/null || true
    TERM_PID=""

    local verdict="inconclusive"
    if [[ "$content" == "$PAYLOAD"* && "$keystroke" == "delivered" ]]; then
        verdict="paste"
    elif [[ "$keystroke" == "not-delivered" ]]; then
        verdict="keystroke-not-delivered"
    fi

    echo "| $terminal | $combo | $focused | $keystroke | \`$content\` | $([[ -f "$shot" ]] && echo yes || echo no) | $verdict |" >>"$RESULTS.rows"
    echo "s3: $terminal $combo -> $verdict"
}

: >"$RESULTS.rows"
run ptyxis ctrl-shift-insert "$OUT_DIR/s3-ptyxis-csi.out"
run ptyxis shift-insert "$OUT_DIR/s3-ptyxis-si.out"
run gnome-terminal ctrl-shift-insert "$OUT_DIR/s3-gnome-terminal-csi.out"
run gnome-terminal shift-insert "$OUT_DIR/s3-gnome-terminal-si.out"

rows="$(cat "$RESULTS.rows")"
cat >"$RESULTS" <<EOF
# Spike S3 — headless terminal checks (TASK-0.3.4)

Each run puts a known payload on the clipboard through the spike's \`SelectionSourceMemory\`,
opens a terminal running \`cat > <file>\` in a fresh window, sends the combo, then Return and Ctrl+D,
and compares what the terminal received. Date: $DATE.

Command: \`python3 .agents/scripts/bounded.py -- project-code/linuxxy/spikes/s3-paste/run-terminals.sh\`

| Terminal | Combo | Focused window | Keystroke delivery | Terminal received | Screenshot | Verdict |
|---|---|---|---|---|---|---|
$rows

## Reading the headless result

A headless GNOME Shell has no input pipeline to a client: the virtual keyboard's keyvals are
accepted by the compositor, but no client receives them (a focused \`cat\` does not even see Ctrl+D,
so its window stays open), and no client receives a clipboard offer either (\`wl-paste\` hangs). The
paste matrix is therefore a **live-round** check; this file records that the spike's plumbing works
(focus is reported, combos are sent) and that the headless shell cannot answer the paste question.
EOF

echo "s3: results in $RESULTS"
INNER

"$REPO_ROOT/scripts/headless-shell.sh" \
    --log "$OUT_DIR/headless-s3-shell.log" \
    --extension linuxxy-spike@smlblr.github.io \
    -- bash "$OUT_DIR/terminals-inner.sh" "$OUT_DIR"
