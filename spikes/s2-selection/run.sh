#!/usr/bin/env bash
# Spike S2 headless run (TASK-0.3.3): can the shell own a multi-type clipboard with no focused
# Linuxxy window? Headless only — the live session's clipboard is never touched.
#
# Run from the workspace root:
#   python3 .agents/scripts/bounded.py -- project-code/linuxxy/spikes/s2-selection/run.sh [OUT_DIR]
set -euo pipefail

SPIKE_DIR="$(cd "$(dirname "$0")" && pwd)"
REPO_ROOT="$(cd "$SPIKE_DIR/../.." && pwd)"
WORKSPACE_ROOT="$(cd "$REPO_ROOT/../.." && pwd)"
DATE="$(date +%F)"
OUT_DIR="${1:-$WORKSPACE_ROOT/verification-archive/${DATE}_TASK-0.3.3}"
mkdir -p "$OUT_DIR"

cd "$REPO_ROOT"

# The 5 MB fixture is generated on demand and never committed (TASK-0.3.3).
if [[ ! -f "$SPIKE_DIR/fixtures/image-5mb.png" ]]; then
    python3 - "$SPIKE_DIR/fixtures/image-5mb.png" <<'PY'
import struct, zlib, random, sys
random.seed(2)
w = h = 1300
raw = b''.join(b'\x00' + bytes(random.randrange(256) for _ in range(w * 3)) for _ in range(h))
def chunk(tag, data):
    return struct.pack('>I', len(data)) + tag + data + struct.pack('>I', zlib.crc32(tag + data) & 0xffffffff)
ihdr = struct.pack('>IIBBBBB', w, h, 8, 2, 0, 0, 0)
with open(sys.argv[1], 'wb') as fh:
    fh.write(b'\x89PNG\r\n\x1a\n' + chunk(b'IHDR', ihdr) + chunk(b'IDAT', zlib.compress(raw, 6)) + chunk(b'IEND', b''))
PY
fi

cargo build --manifest-path spikes/s2-selection/Cargo.toml

cat >"$OUT_DIR/inner.sh" <<'INNER'
set -uo pipefail

OUT_DIR="$1"
S="io.github.smlblr.LinuxxySpike"
O="/io/github/smlblr/LinuxxySpike"
S2="io.github.smlblr.LinuxxySpike.S2"
S2O="/io/github/smlblr/LinuxxySpike/S2"
BIN="$LINUXXY_REPO_ROOT/spikes/s2-selection/target/debug/s2-selection-spike"
FIX="$LINUXXY_REPO_ROOT/spikes/s2-selection/fixtures"
RESULTS="$OUT_DIR/headless-s2-results.md"
DATE="$(date +%F)"
SHELL_PID="$(cat "$LINUXXY_PID_FILE" 2>/dev/null || echo 0)"
APP_PID=""

cleanup() {
    if [[ -n "$APP_PID" ]] && kill -0 "$APP_PID" 2>/dev/null; then
        kill -TERM "$APP_PID" 2>/dev/null || true
        wait "$APP_PID" 2>/dev/null || true
    fi
}
trap cleanup EXIT

spike() { timeout 15 gdbus call --session --dest "$S" --object-path "$O" --method "$S.$1" "${@:2}"; }
appside() { timeout 15 gdbus call --session --dest "$S2" --object-path "$S2O" --method "$S2.$1" "${@:2}"; }
rss() { ps -o rss= -p "$SHELL_PID" 2>/dev/null | tr -d ' '; }

# Read the current selection through Mutter's transfer into the app side's pipe sink, then have the
# app side dump what it received. The shell itself never calls S2SinkDump: its reply never reaches
# a GJS caller (measured, TASK-0.3.3).
read_selection() { # mime, expected-file, label
    local mime="$1" expected="$2" label="$3"
    local sink="$OUT_DIR/sink-$label.bin"
    rm -f "$sink"
    spike S2Read "$mime" >/dev/null
    local result='s2 read pending'
    for _ in $(seq 1 30); do
        result="$(spike S2ReadResult 2>&1)"
        [[ "$result" != *pending* ]] && break
        sleep 0.5
    done
    local dumped
    dumped="$(appside S2SinkDump "$sink" 2>&1)"
    local verdict="unreadable"
    if [[ -f "$sink" ]] && cmp -s "$sink" "$expected"; then
        verdict="match"
    elif [[ -f "$sink" ]]; then
        verdict="mismatch"
    fi
    echo "| $mime | $result | $dumped | $(wc -c <"$sink" 2>/dev/null || echo 0) | $verdict |"
}

"$BIN" "$FIX" >"$OUT_DIR/app-side.log" 2>&1 &
APP_PID=$!
sleep 1

spike S2Keyboard >/dev/null

# Reader probe: the sanctioned readers need a focused client, which a headless seat cannot give.
wl_types="$(timeout 8 wl-paste --list-types 2>&1)"; wl_rc=$?
wl_text="$(timeout 8 wl-paste --type text/plain 2>&1)"; wl_text_rc=$?

# Path 1 — the multi-type subclass.
subclass_result="$(spike S2SetSubclass "['text/plain;charset=utf-8','text/plain','UTF8_STRING','STRING','TEXT','text/html','image/png','text/uri-list']" 2>&1)"
subclass_mimes="$(spike S2Mimetypes 2>&1)"

# Path 2 — Meta.SelectionSourceMemory, one type (the fallback's baseline).
memory_result="$(spike S2SetMemory text/plain 'spike-s2-memory-value' 2>&1)"
memory_mimes="$(spike S2Mimetypes 2>&1)"
printf '%s' 'spike-s2-memory-value' >"$OUT_DIR/expected-text.bin"
memory_read="$(read_selection text/plain "$OUT_DIR/expected-text.bin" text)"

# Path 2 with the 5 MB PNG: where the fallback's cost shows.
rss_before="$(rss)"
five_mb_result="$(spike S2SetMemoryFile image/png "$FIX/image-5mb.png" 2>&1)"
rss_after="$(rss)"
five_mb_read="$(read_selection image/png "$FIX/image-5mb.png" 5mb)"

# Ownership lifetime: the shell owns the selection, so the type list survives the app-side exit.
kill -TERM "$APP_PID" 2>/dev/null || true
wait "$APP_PID" 2>/dev/null || true
APP_PID=""
sleep 1
after_exit_mimes="$(spike S2Mimetypes 2>&1)"

cat >"$RESULTS" <<EOF
# Spike S2 — headless results (TASK-0.3.3)

Question (PROJECT-PLAN §2.5): *How does \`linuxxy select\` set a multi-type clipboard on GNOME with
no focused Linuxxy window — a GJS subclass of \`Meta.SelectionSource\` serving all types, or
\`Meta.SelectionSourceMemory\` with the single best type?* One isolated headless GNOME Shell 50.1
with \`linuxxy-spike@smlblr.github.io\` beside the product extension; the app side is
\`spikes/s2-selection\`, which serves fixtures over pipes and acts as the reader's sink.

- Command: \`python3 .agents/scripts/bounded.py -- project-code/linuxxy/spikes/s2-selection/run.sh\`
- Raw logs: \`headless-s2-shell.log\` (gnome-shell + extension), \`app-side.log\` (the spike binary).
- Date: $DATE
- The 5 MB PNG fixture is generated on demand (\`fixtures/image-5mb.png\`), never committed.

## Outcome

_To be written after inspecting the table below (TASK-0.3.3): A, B or C, the Mutter vfuncs used or
why GJS refused them, the reader that worked, and the bus member M3 would need._

## Reader

| Reader | Result |
|---|---|
| \`wl-paste --list-types\` | rc=$wl_rc, output: \`$wl_types\` |
| \`wl-paste --type text/plain\` | rc=$wl_text_rc, output: \`$wl_text\` |
| Mutter \`Meta.Selection.transfer_async\` into a pipe the app side drains | used for every row below |

## Path 1 — GJS subclass of Meta.SelectionSource

- \`S2SetSubclass\` → \`$subclass_result\`
- type list after the attempt → \`$subclass_mimes\`

## Path 2 — Meta.SelectionSourceMemory

| Step | Result |
|---|---|
| \`S2SetMemory text/plain\` | $memory_result |
| type list | $memory_mimes |
| \`S2SetMemoryFile image/png\` (5 MB PNG) | $five_mb_result |
| shell RSS before / after the 5 MB set | $rss_before kB / $rss_after kB |
| type list after the app-side process exited | $after_exit_mimes |

## Byte comparison (reader → sink → file vs fixture)

| MIME | Read result | Sink dump | Bytes | Verdict |
|---|---|---|---|---|
$memory_read
$five_mb_read
EOF

echo "s2: results in $RESULTS"
grep -c 'match' "$RESULTS" >/dev/null || true
INNER

"$REPO_ROOT/scripts/headless-shell.sh" \
    --log "$OUT_DIR/headless-s2-shell.log" \
    --extension linuxxy-spike@smlblr.github.io \
    -- bash "$OUT_DIR/inner.sh" "$OUT_DIR"
