#!/usr/bin/env bash
# Spike S4 headless run (TASK-0.3.5): stream 1/10/50 MB clipboard payloads through the shell's
# `transfer_async` into a pipe and measure frames, handler time, wall time and RSS.
#
# Run from the workspace root:
#   python3 .agents/scripts/bounded.py -- project-code/linuxxy/spikes/s4-stream/run.sh [OUT_DIR]
set -euo pipefail

SPIKE_DIR="$(cd "$(dirname "$0")" && pwd)"
REPO_ROOT="$(cd "$SPIKE_DIR/../.." && pwd)"
WORKSPACE_ROOT="$(cd "$REPO_ROOT/../.." && pwd)"
DATE="$(date +%F)"
OUT_DIR="${1:-$WORKSPACE_ROOT/verification-archive/${DATE}_TASK-0.3.5}"
FIXTURES="$SPIKE_DIR/fixtures"
mkdir -p "$OUT_DIR" "$FIXTURES"

# Incompressible random-pixel PNGs so compression cannot shrink the payload; never committed.
python3 - "$FIXTURES" <<'PY'
import struct, sys, zlib, random, os
out = sys.argv[1]
def png(path, size_bytes, seed):
    random.seed(seed)
    side = int((size_bytes / 3) ** 0.5) + 1
    raw = b''.join(b'\x00' + bytes(random.randrange(256) for _ in range(side * 3)) for _ in range(side))
    def chunk(tag, data):
        return struct.pack('>I', len(data)) + tag + data + struct.pack('>I', zlib.crc32(tag + data) & 0xffffffff)
    ihdr = struct.pack('>IIBBBBB', side, side, 8, 2, 0, 0, 0)
    with open(path, 'wb') as fh:
        fh.write(b'\x89PNG\r\n\x1a\n' + chunk(b'IHDR', ihdr) + chunk(b'IDAT', zlib.compress(raw, 1)) + chunk(b'IEND', b''))
    return os.path.getsize(path)
for label, size in (('1mb', 1 * 1024 * 1024), ('10mb', 10 * 1024 * 1024), ('50mb', 50 * 1024 * 1024)):
    print(label, png(os.path.join(out, f'image-{label}.png'), size, size))
PY

cargo build --manifest-path "$REPO_ROOT/spikes/s4-stream/Cargo.toml"

cat >"$OUT_DIR/inner.sh" <<'INNER'
set -uo pipefail

OUT_DIR="$1"
FIXTURES="$2"
RUNS="${3:-20}"
S="io.github.smlblr.LinuxxySpike"
O="/io/github/smlblr/LinuxxySpike"
BIN="$LINUXXY_REPO_ROOT/spikes/s4-stream/target/debug/s4-stream-spike"
RESULTS="$OUT_DIR/headless-s4-results.md"
SHELL_PID="$(cat "$LINUXXY_PID_FILE" 2>/dev/null || echo 0)"

spike() { timeout 30 gdbus call --session --dest "$S" --object-path "$O" --method "$S.$1" "${@:2}"; }

spike S4Animate >/dev/null
sleep 2

summary=""
for label in 1mb 10mb 50mb; do
    fixture="$FIXTURES/image-$label.png"
    spike S2SetMemoryFile image/png "$fixture" >/dev/null
    spike S4Reset >/dev/null
    rss_before="$(awk '/VmRSS/{print $2}' "/proc/$SHELL_PID/status" 2>/dev/null)"
    loadavg="$(cut -d' ' -f1-3 /proc/loadavg)"

    "$BIN" image/png "$OUT_DIR" "$RUNS" "$SHELL_PID" >"$OUT_DIR/s4-runs-$label.log" 2>&1
    runs_completed="$(grep -c '^run ' "$OUT_DIR/s4-runs-$label.log" || true)"
    matches=0
    for file in "$OUT_DIR"/s4-image_png-*.bin; do
        [[ -f "$file" ]] || continue
        cmp -s "$file" "$fixture" && matches=$((matches + 1))
    done
    rss_after="$(awk '/VmRSS/{print $2}' "/proc/$SHELL_PID/status" 2>/dev/null)"
    stats="$(spike S4Stats 2>&1)"
    agg="$(python3 - "$OUT_DIR/s4-runs-$label.log" <<'PY'
import re, sys
wall = []
for line in open(sys.argv[1]):
    m = re.search(r'wall_ms=(\d+)', line)
    if m:
        wall.append(int(m.group(1)))
wall.sort()
def pick(p):
    return wall[min(len(wall) - 1, int(len(wall) * p))] if wall else 0
print(f"wall_p50={pick(0.5)} wall_p95={pick(0.95)} wall_max={wall[-1] if wall else 0}")
PY
)"
    peak="$(grep -o 'rss_peak_kb=[0-9]*' "$OUT_DIR/s4-runs-$label.log" | sed 's/.*=//' | sort -n | tail -1)"
    summary+="| $label | $runs_completed | $matches/$runs_completed | $stats | $agg | ${rss_before:-?} / ${peak:-?} / ${rss_after:-?} | $loadavg |"$'\n'
    rm -f "$OUT_DIR"/s4-image_png-*.bin
done

spike S4Stop >/dev/null

cat >"$RESULTS" <<EOF
# Spike S4 — headless results (TASK-0.3.5)

Question (PROJECT-PLAN §2.5): *Does a 50 MB image stream through \`transfer_async\` into a pipe
without measurable shell stall (§14)?* One isolated headless GNOME Shell 50.1 (\`--virtual-monitor
1920x1080@60\`) with the spike extension, whose stage carries a continuously animated 10x10 actor so
frames really happen. The app side (\`spikes/s4-stream\`) creates a pipe, hands the write end to the
spike's \`S4Read\`, drains the read end from the first byte (a pipe holds 64 KiB) and reports.

- Command: \`python3 .agents/scripts/bounded.py -- project-code/linuxxy/spikes/s4-stream/run.sh\`
- Runs per size: $RUNS (the time box's compromise; §14's definition is 100 — recorded, not met).
- Date: $(date +%F)
- **Source caveat:** \`wl-copy\` cannot own the clipboard in a headless shell ("This seat has no
  keyboard"), so the source is the spike's own \`Meta.SelectionSourceMemory\` holding the fixture.
  The transfer path under test — Mutter's \`transfer_async\` streaming the selection into the pipe —
  is the same one a client source would exercise; only the bytes' origin differs, and the RSS
  baseline already contains them.
- Handler time is the §14 metric "extension main-thread work per clipboard change" (here: the
  \`S4Read\` call up to \`transfer_async\` returning); frame intervals come from \`after-paint\`.

## Outcome

_To be written after inspecting the table below (TASK-0.3.5): A, B or C, the §14 rows compared, any
cap proposed for §5.1, and the back-pressure note._

## Measurements

| Size | Runs | Byte match | Extension stats | Wall time (ms) | Shell RSS before/peak/after (kB) | loadavg |
|---|---|---|---|---|---|---|
$summary

## §14 rows this is compared against

| Metric | §14 target |
|---|---|
| Extension main-thread work per clipboard change | ≤ 0.5 ms (P50), ≤ 2 ms (P95) |
| Any gnome-shell frame during a 50 MB image capture | ≤ 16.7 ms (no dropped frame at 60 Hz) |
| Copy → item stored, 10 MB image | ≤ 800 ms (P50), ≤ 1.5 s (P95) — the spike excludes storage, so its wall time is a lower bound |

## Evidence

- \`s4-runs-<size>.log\` — one line per run (bytes, wall time, RSS before/peak).
- \`headless-s4-shell.log\` — gnome-shell output with the extension's \`s4 …\` lines.
EOF

echo "s4: results in $RESULTS"
INNER

"$REPO_ROOT/scripts/headless-shell.sh" \
    --log "$OUT_DIR/headless-s4-shell.log" \
    --extension linuxxy-spike@smlblr.github.io \
    --virtual-monitor 1920x1080@60 \
    -- bash "$OUT_DIR/inner.sh" "$OUT_DIR" "$FIXTURES" 20
