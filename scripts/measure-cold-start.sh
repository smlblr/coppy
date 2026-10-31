#!/usr/bin/env bash
# PROJECT-PLAN §14's "App cold start → D-Bus name owned" row (≤ 300 ms P50, ≤ 500 ms P95), TASK-4.2.4.
#   measure-cold-start.sh [--evidence DIR]
# 1. Release binary, typical history (10,000 unpinned + 20 pinned), a private session bus whose service
#    file runs the binary directly: `StartServiceByName` sent → `NameOwnerChanged` seen, 100 runs
#    (cold-start-probe.py), after one run whose files' pages were dropped (the cold-cache figure).
#    The page cache is otherwise warm: the second start of a session is the common case (§14).
# 2. The same 20 times inside the headless GNOME Shell with the extension (the bridge is present), then
#    20 shortcut presses with no app running → the popup's first frame (not a §14 row).
# Needs the external disk like every build (target-dir.sh) and the system python (`gi`).
set -euo pipefail

EVIDENCE_ARG=""
if [[ "${1:-}" == "--evidence" ]]; then
    EVIDENCE_ARG="${2:?--evidence needs a directory}"
    shift 2
fi
SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
WORKSPACE_ROOT="$(cd "$REPO_ROOT/../.." && pwd)"
EVIDENCE="${EVIDENCE_ARG:-$WORKSPACE_ROOT/verification-archive/$(date +%Y-%m-%d)_TASK-4.2.4}"
mkdir -p "$EVIDENCE"
EVIDENCE="$(cd "$EVIDENCE" && pwd)"
RUNS="${COPPY_COLD_RUNS:-100}"
HEADLESS_RUNS="${COPPY_COLD_HEADLESS_RUNS:-20}"
PYTHON=/usr/bin/python3

TARGET_DIR="$("$SCRIPT_DIR/target-dir.sh")"
export CARGO_TARGET_DIR="$TARGET_DIR"
cd "$REPO_ROOT"
cargo build --release -p coppy --bin coppy
cargo build --release -p coppy-core --example coppy-fixture
APP_BIN="$TARGET_DIR/release/coppy"
FIXTURE_BIN="$TARGET_DIR/release/examples/coppy-fixture"
SCHEMA_DIR="$(dirname "$(find -L "$TARGET_DIR/release" -path '*coppy-*/out/schemas/gschemas.compiled' | head -1)")"
COMMIT="$(git -C "$REPO_ROOT" rev-parse --short HEAD)$(git -C "$REPO_ROOT" diff --quiet || echo '+dirty')"

TMP="$(mktemp -d -t coppy-cold.XXXXXX)"
trap 'rm -rf "$TMP"' EXIT
DATA="$TMP/data"
"$FIXTURE_BIN" --dir "$DATA/coppy" --items 10000 --pins 20 --profile typical >/dev/null

echo "== 1. $RUNS starts on a private bus, release build, typical history"
GSETTINGS_SCHEMA_DIR="$SCHEMA_DIR" COPPY_HISTORY_SIZE=65535 XDG_DATA_HOME="$DATA" RUST_LOG=info \
    dbus-run-session -- "$PYTHON" "$SCRIPT_DIR/cold-start-probe.py" "$RUNS" "$APP_BIN" "$EVIDENCE/cold-start-private-bus.json" \
    --evict "$DATA/coppy" "$APP_BIN" "$SCHEMA_DIR"

cat >"$TMP/wrapper.sh" <<WRAP
#!/bin/sh
export GSETTINGS_SCHEMA_DIR='$SCHEMA_DIR' COPPY_HISTORY_SIZE=65535 XDG_DATA_HOME='$DATA' RUST_LOG=info
exec '$APP_BIN' >>'$TMP/headless-app.log' 2>&1
WRAP
chmod +x "$TMP/wrapper.sh"

cat >"$TMP/inner.sh" <<'INNER'
#!/usr/bin/env bash
set -euo pipefail
PYTHON="$1" PROBE="$2" WRAPPER="$3" RUNS="$4" OUT="$5"
TS=(gdbus call --session --dest io.github.smlblr.CoppyTestSource --object-path /io/github/smlblr/CoppyTestSource)
TSI=io.github.smlblr.CoppyTestSource1
bus() { gdbus call --session --dest org.freedesktop.DBus --object-path /org/freedesktop/DBus --method "org.freedesktop.DBus.$1" "${@:2}"; }
owned() { [[ "$(bus NameHasOwner io.github.smlblr.Coppy)" == "(true,)" ]]; }

"$PYTHON" "$PROBE" "$RUNS" "$WRAPPER" "$OUT/cold-start-headless-shell.json"

# Shortcut with no app running -> the popup's first frame, on the shell's own clock.
: >"$OUT/press-to-frame-ms.txt"
for _ in $(seq 1 "$RUNS"); do
    if owned; then
        pid="$(bus GetConnectionUnixProcessID io.github.smlblr.Coppy | sed -n 's/^(uint32 \([0-9]*\),)$/\1/p')"
        kill -TERM "$pid"
        for _ in $(seq 1 150); do owned || break; sleep 0.1; done
        sleep 0.5
    fi
    "${TS[@]}" --method "$TSI.ArmPopupObserver" >/dev/null
    t0="$("${TS[@]}" --method "$TSI.TriggerShortcut" | sed -n 's/^(int64 \(-\?[0-9]*\),)$/\1/p')"
    report=""
    for _ in $(seq 1 100); do
        report="$("${TS[@]}" --method "$TSI.PopupObserverReport")"
        [[ "$report" == *first_frame_us=* && "$report" != *"first_frame=none"* ]] && break
        sleep 0.1
    done
    frame="$(sed -n 's/.*first_frame_us=\([0-9]*\).*/\1/p' <<<"$report")"
    [[ -n "$frame" && -n "$t0" ]] || { echo "no first frame: $report" >&2; exit 1; }
    awk -v a="$t0" -v b="$frame" 'BEGIN {printf "%.1f\n", (b - a) / 1000}' >>"$OUT/press-to-frame-ms.txt"
    sleep 1
done
pid="$(bus GetConnectionUnixProcessID io.github.smlblr.Coppy | sed -n 's/^(uint32 \([0-9]*\),)$/\1/p')"
kill -TERM "$pid" 2>/dev/null || true
INNER
chmod +x "$TMP/inner.sh"

echo "== 2. $HEADLESS_RUNS starts and presses inside the headless shell (the extension and the bridge present)"
"$SCRIPT_DIR/headless-shell.sh" --no-desktop-entry --extension "coppy-test-source@smlblr.github.io" -- \
    "$TMP/inner.sh" "$PYTHON" "$SCRIPT_DIR/cold-start-probe.py" "$TMP/wrapper.sh" "$HEADLESS_RUNS" "$EVIDENCE"

"$PYTHON" - "$EVIDENCE" "$COMMIT" "$RUNS" <<'REPORT'
import json, sys
ev, commit, runs = sys.argv[1], sys.argv[2], int(sys.argv[3])
priv = json.load(open(f"{ev}/cold-start-private-bus.json"))
head = json.load(open(f"{ev}/cold-start-headless-shell.json"))
frames = sorted(float(x) for x in open(f"{ev}/press-to-frame-ms.txt").read().split())
def pct(v, p):
    s = sorted(v)
    return s[min(len(s) - 1, int(len(s) * p))]
ok = priv["p50"] <= 300 and priv["p95"] <= 500
combined = {"commit": commit, "private_bus": priv, "headless_shell": head, "press_to_first_frame_ms": frames,
            "verdict": "pass" if ok else "miss"}
json.dump(combined, open(f"{ev}/cold-start.json", "w"), indent=1)
cold = priv["cold_cache"]
def cond(c):
    return f"load {' '.join(c['load'])}, governor {c['governor']}, top: {'; '.join(c['top'][:5])}"
md = [
    "# App cold start → D-Bus name owned (PROJECT-PLAN §14, TASK-4.2.4)", "",
    f"Generated by `scripts/measure-cold-start.sh` (commit `{commit}`), release build, typical history "
    "(10,000 unpinned + 20 pinned). Start = `StartServiceByName` sent, stop = `NameOwnerChanged` with a new owner, "
    "both stamped by one process (`cold-start-probe.py`, `time.monotonic_ns()`). Page cache warm between runs (§14's "
    "second-start case); the app runs 1 s after the name is owned, is stopped, and is given 200 ms before the next run.", "",
    "| Where | Runs | P50 ms | P95 ms | Max ms | Budget | Verdict |", "|---|---|---|---|---|---|---|",
    f"| private session bus, no shell | {priv['runs']} | {priv['p50']:.1f} | {priv['p95']:.1f} | {priv['max']:.1f} | ≤ 300 / ≤ 500 | **{'pass' if ok else 'miss'}** |",
    f"| headless GNOME Shell, extension and bridge present | {head['runs']} | {head['p50']:.1f} | {head['p95']:.1f} | {head['max']:.1f} | (same, a check of the bridge's effect) | — |",
    "", "## Cold page cache", "",
    f"One run after `posix_fadvise(DONTNEED)` on {cold['files_dropped']} of {cold['files']} files (the binary, the libraries it maps, the schemas and the history database): "
    f"name owned after **{cold['owned_ms']:.1f} ms** (the bus reply came after {cold['reply_ms']:.1f} ms). Only these files' pages are dropped, "
    "not inodes or directory entries, and nothing needs root.", "",
    "## Shortcut press with no app running → the popup's first frame (not a §14 row)", "",
    f"{len(frames)} runs in the headless shell, release build: P50 {pct(frames, .5):.0f} ms, P95 {pct(frames, .95):.0f} ms, max {frames[-1]:.0f} ms "
    "(the shell's `TriggerShortcut` stamp → the new popup window's `first-frame`; includes the app's start, the bridge probe and the replay on the Ready name).", "",
    "## Conditions", "",
    f"- Private bus run, start: {cond(priv['conditions'][0])}", f"- Private bus run, end: {cond(priv['conditions'][1])}",
    f"- Headless run, start: {cond(head['conditions'][0])}", f"- Headless run, end: {cond(head['conditions'][1])}",
]
open(f"{ev}/cold-start.md", "w").write("\n".join(md) + "\n")
print("\n".join(md[6:10]))
print(f"press -> first frame: P50 {pct(frames, .5):.0f} ms, P95 {pct(frames, .95):.0f} ms")
REPORT
echo "measure-cold-start: $EVIDENCE/cold-start.md"
