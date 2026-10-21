#!/usr/bin/env bash
# PROJECT-PLAN §14's popup, search and paste rows, RSS and idle CPU on the 10,000 + 20 fixture
# (TASK-2.4.2). Every number in popup-performance.md comes from this script's own measurements.
#   measure-popup.sh               headless: shortcut → first frame, search compute, RSS, idle CPU
#   measure-popup.sh --live-paste  live session: Return → paste delivered (tests/e2e/live.md)
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
WORKSPACE_ROOT="$(cd "$REPO_ROOT/../.." && pwd)"
EVIDENCE="$WORKSPACE_ROOT/verification-archive/$(date +%Y-%m-%d)_Phase-2.4"
mkdir -p "$EVIDENCE"
RUNS="${LINUXXY_MEASURE_RUNS:-100}"
MODE="${1:-headless}"

TARGET_DIR="$("$SCRIPT_DIR/target-dir.sh")"
export CARGO_TARGET_DIR="$TARGET_DIR"
cd "$REPO_ROOT"
# §14 times the product, so the release profile; the search runs in the release test binary.
cargo build --release -p linuxxy --bin linuxxy
cargo build --release -p linuxxy-core --example linuxxy-fixture
APP_BIN="$TARGET_DIR/release/linuxxy"
FIXTURE_BIN="$TARGET_DIR/release/examples/linuxxy-fixture"
SCHEMA_DIR="$(dirname "$(find -L "$TARGET_DIR/release" -path '*linuxxy-*/out/schemas/gschemas.compiled' | head -1)")"
COMMIT="$(git -C "$REPO_ROOT" rev-parse --short HEAD)$(git -C "$REPO_ROOT" diff --quiet || echo '+dirty')"

conditions() {
    printf 'load=%s temp=%s' "$(cut -d' ' -f1-3 /proc/loadavg)" \
        "$(sensors 2>/dev/null | grep -F 'Package id 0:' | head -1 | sed -E 's/[[:space:]]+/ /g; s/\(.*//' || echo unavailable)"
}

TMP="$(mktemp -d -t linuxxy-measure.XXXXXX)"
trap 'rm -rf "$TMP"' EXIT
LABEL="headless"
[[ "$MODE" == "--live-paste" ]] && LABEL="live-paste"
RESULTS="$EVIDENCE/popup-measure-$LABEL.json"

if [[ "$MODE" == "--live-paste" ]]; then
    exec "$SCRIPT_DIR/measure-popup-live.sh" "$APP_BIN" "$SCHEMA_DIR" "$RUNS" "$RESULTS" "$COMMIT"
fi

TEST_BIN="$(cargo test --release -p linuxxy --bin linuxxy --no-run --message-format=json 2>/dev/null \
    | jq -r 'select(.profile.test == true) | .executable' | grep -v '^null$' | tail -n 1)"
[[ -x "$TEST_BIN" ]] || { echo "measure-popup: release test binary not built" >&2; exit 1; }

# §14's budgets hold on the typical history; the stress history (M1's adversarial mix) only has to
# stay interactive, P95 ≤ 100 ms (C-033).
DATA="$TMP/data"
"$FIXTURE_BIN" --dir "$DATA/linuxxy" --items 10000 --pins 20 --profile typical >/dev/null
STRESS="$TMP/stress"
"$FIXTURE_BIN" --dir "$STRESS/linuxxy" --items 10000 --pins 20 --profile stress >/dev/null
COND_START="$(conditions)"

cat >"$TMP/inner.sh" <<'INNER'
#!/usr/bin/env bash
set -euo pipefail
APP_BIN="$1" DATA="$2" RUNS="$3" OUT="$4" SAMPLER="$5"
TS=(gdbus call --session --dest io.github.smlblr.LinuxxyTestSource --object-path /io/github/smlblr/LinuxxyTestSource)
TSI=io.github.smlblr.LinuxxyTestSource1
APP_LOG="$OUT/app.log"
LINUXXY_HISTORY_SIZE=65535 LINUXXY_DEBUG_TIMING=1 XDG_DATA_HOME="$DATA" RUST_LOG=info "$APP_BIN" >"$APP_LOG" 2>&1 &
APP_PID=$!
trap 'kill -TERM "$APP_PID" 2>/dev/null || true; wait "$APP_PID" 2>/dev/null || true' EXIT
for _ in $(seq 1 200); do grep -Fq 'bridge state: Ok' "$APP_LOG" && break; sleep 0.05; done
grep -Fq 'bridge state: Ok' "$APP_LOG" || { echo "app did not reach bridge state Ok" >&2; exit 1; }

popup_shown() { "${TS[@]}" --method "$TSI.Layout" | grep -q 'linuxxy-popup'; }
toggle() { gdbus call --session --dest io.github.smlblr.Linuxxy --object-path /io/github/smlblr/Linuxxy --method io.github.smlblr.Linuxxy.App1.TogglePopup >/dev/null; }
wait_gone() { for _ in $(seq 1 200); do popup_shown || return 0; sleep 0.02; done; echo "popup did not close" >&2; exit 1; }
# RSS and its private part: a GL renderer maps its driver (llvmpipe headless) as shared pages.
rss_kb() { echo "$(awk '/^VmRSS/ {print $2}' "/proc/$APP_PID/status") $(awk '/^Anonymous/ {print $2}' "/proc/$APP_PID/smaps_rollup")"; }

# One open/close before t = 0, then M1's 60 s window (VERIFICATION-REPORT §7), 5 s after start-up.
sleep 5
echo "$(rss_kb)" >"$OUT/rss-never-opened"
"${TS[@]}" --method "$TSI.TriggerShortcut" >/dev/null
for _ in $(seq 1 200); do popup_shown && break; sleep 0.02; done
toggle; wait_gone
sleep 1
python3 -I "$SAMPLER" "$APP_PID" 60 >"$OUT/idle-before.json"

echo "$(rss_kb)" >"$OUT/rss-before"
: >"$OUT/first-frame.txt"
for i in $(seq 1 "$RUNS"); do
    "${TS[@]}" --method "$TSI.ArmPopupObserver" >/dev/null
    t0="$("${TS[@]}" --method "$TSI.TriggerShortcut" | sed -E 's/^\(int64 (-?[0-9]+),\)$/\1/')"
    report=""
    for _ in $(seq 1 300); do
        report="$("${TS[@]}" --method "$TSI.PopupObserverReport")"
        [[ "$report" == *first_frame_us=[1-9]* ]] && break
        sleep 0.01
    done
    ff="$(sed -nE 's/.*first_frame_us=([0-9]+).*/\1/p' <<<"$report")"
    win="$(sed -nE 's/.*window_id=([0-9]+).*/\1/p' <<<"$report")"
    [[ -n "$ff" && -n "$t0" ]] || { echo "run $i: no first frame ($report)" >&2; exit 1; }
    echo "$i $win $t0 $ff $((ff - t0))" >>"$OUT/first-frame.txt"
    toggle; wait_gone
    sleep 0.15
done
sleep 5
echo "$(rss_kb)" >"$OUT/rss-after"
python3 -I "$SAMPLER" "$APP_PID" 60 >"$OUT/idle-after.json"
# GLib's thread pools retire idle workers after 15 s; a window that starts 20 s after the last
# open/close shows whether anything but that retirement ticks (TASK-2.4.2).
"${TS[@]}" --method "$TSI.TriggerShortcut" >/dev/null
for _ in $(seq 1 200); do popup_shown && break; sleep 0.02; done
toggle; wait_gone
sleep 20
python3 -I "$SAMPLER" "$APP_PID" 60 >"$OUT/idle-settled.json"
INNER
chmod +x "$TMP/inner.sh"

cat >"$TMP/sampler.py" <<'PY'
# Process and per-thread utime + stime every second (fields 14, 15 of /proc/<pid>/[task/<tid>/]stat).
# A process counter that moves while no live thread's does points at a thread that exited.
import json, os, sys, time
pid, seconds = int(sys.argv[1]), int(sys.argv[2])
def ticks(path):
    with open(path) as f:
        fields = f.read().rsplit(")", 1)[1].split()
    return int(fields[11]) + int(fields[12])
def threads():
    out = {}
    for tid in os.listdir(f"/proc/{pid}/task"):
        try:
            with open(f"/proc/{pid}/task/{tid}/comm") as f:
                comm = f.read().strip()
            out[tid] = [comm, ticks(f"/proc/{pid}/task/{tid}/stat")]
        except OSError:
            pass
    return out
samples = []
for s in range(seconds + 1):
    samples.append({"t": s, "process": ticks(f"/proc/{pid}/stat"), "threads": threads()})
    if s < seconds:
        time.sleep(1)
first, last = samples[0], samples[-1]
seen = {}
for smp in samples:
    for tid, (comm, _) in smp["threads"].items():
        seen.setdefault(tid, [comm, smp["t"], smp["t"]])[2] = smp["t"]
moved = {tid: [comm, last["threads"][tid][1] - first["threads"][tid][1]]
         for tid, (comm, _) in last["threads"].items() if tid in first["threads"]
         and last["threads"][tid][1] != first["threads"][tid][1]}
churn = {tid: v for tid, v in seen.items() if v[1] > 0 or v[2] < seconds}
ticks_per_s = [b["process"] - a["process"] for a, b in zip(samples, samples[1:])]
print(json.dumps({"ticks_delta": last["process"] - first["process"], "moved_threads": moved,
                  "churned_threads": churn, "ticks_per_second": ticks_per_s,
                  "threads_start": first["threads"], "threads_end": last["threads"]}))
PY

echo "== headless shell: shortcut → first frame ($RUNS runs), RSS, idle CPU"
"$SCRIPT_DIR/headless-shell.sh" --extension linuxxy-test-source@smlblr.github.io --log "$TMP/shell.log" \
    -- env GSETTINGS_SCHEMA_DIR="$SCHEMA_DIR" bash "$TMP/inner.sh" "$APP_BIN" "$DATA" "$RUNS" "$TMP" "$TMP/sampler.py"
cp "$TMP/app.log" "$EVIDENCE/measure-popup-app.log"

echo "== search compute per mode ($RUNS runs each, in-process on the fixture store)"
: >"$TMP/search.log"
: >"$TMP/search-stress.log"
for profile in typical stress; do
    store="$DATA/linuxxy"; log="$TMP/search.log"
    [[ "$profile" == stress ]] && { store="$STRESS/linuxxy"; log="$TMP/search-stress.log"; }
    for mode in exact regexp fuzzy mixed; do
        GSETTINGS_SCHEMA_DIR="$SCHEMA_DIR" "$SCRIPT_DIR/headless-shell.sh" --no-extension -- \
            env GSETTINGS_SCHEMA_DIR="$SCHEMA_DIR" LINUXXY_HISTORY_SIZE=65535 LINUXXY_DEBUG_TIMING=1 \
            LINUXXY_E2E_STORE="$store" LINUXXY_MEASURE_MODE="$mode" LINUXXY_MEASURE_RUNS="$RUNS" \
            LINUXXY_MEASURE_PROFILE="$profile" \
            "$TEST_BIN" --ignored --exact popup::loop_tests::popup_measure_search --nocapture --test-threads=1 \
            >>"$log" 2>&1
    done
done
# Criterion 2's negative: the same search without LINUXXY_DEBUG_TIMING logs no timing line.
"$SCRIPT_DIR/headless-shell.sh" --no-extension -- \
    env GSETTINGS_SCHEMA_DIR="$SCHEMA_DIR" LINUXXY_HISTORY_SIZE=65535 \
    LINUXXY_E2E_STORE="$DATA/linuxxy" LINUXXY_MEASURE_MODE=exact LINUXXY_MEASURE_RUNS=3 \
    "$TEST_BIN" --ignored --exact popup::loop_tests::popup_measure_search --nocapture --test-threads=1 \
    >"$TMP/search-off.log" 2>&1
cp "$TMP/search.log" "$EVIDENCE/measure-popup-search.log"
cp "$TMP/search-stress.log" "$EVIDENCE/measure-popup-search-stress.log"
COND_END="$(conditions)"

python3 -I - "$TMP" "$RESULTS" "$COMMIT" "$RUNS" "$COND_START" "$COND_END" <<'PY'
import json, re, sys
tmp, out, commit, runs, cond_start, cond_end = sys.argv[1:7]
ff = [line.split() for line in open(f"{tmp}/first-frame.txt")]
def searches(path):
    out = {}
    for line in open(path):
        m = re.search(r"timing search compute.*mode=(\w+).*us=(\d+)", line)
        if m:
            out.setdefault(m.group(1).lower(), []).append(int(m.group(2)) / 1000)
    return out
search = searches(f"{tmp}/search.log")
search_stress = searches(f"{tmp}/search-stress.log")
off = sum("timing search compute" in line for line in open(f"{tmp}/search-off.log"))
json.dump({
    "commit": commit, "runs": int(runs), "conditions": [cond_start, cond_end],
    "first_frame_ms": [int(r[4]) / 1000 for r in ff],
    "first_frame_windows": len({r[1] for r in ff}),
    "search_ms": search, "search_stress_ms": search_stress, "timing_lines_without_flag": off,
    "fixture": "typical (C-033) for every budget row; stress for the search ceiling rows",
    "rss_kb": [[int(v) for v in open(f"{tmp}/{name}").read().split()]
               for name in ("rss-never-opened", "rss-before", "rss-after")],
    "idle": [json.load(open(f"{tmp}/idle-{n}.json")) for n in ("before", "after", "settled")],
}, open(out, "w"), indent=1)
PY
python3 -I "$SCRIPT_DIR/popup-performance-report.py" "$EVIDENCE"
