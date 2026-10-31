#!/usr/bin/env bash
# PROJECT-PLAN §14's popup, search and paste rows, RSS and idle CPU on the 10,000 + 20 fixture
# (TASK-2.4.2). Every number in popup-performance.md comes from this script's own measurements.
#   measure-popup.sh [--evidence DIR]               headless: shortcut → first frame, search compute, RSS,
#                                                   idle CPU with the panel icon registered (TASK-3.4.5),
#                                                   the same with the OCR worker busy, and the OCR cost
#   measure-popup.sh [--evidence DIR] --live-paste  live session: Return → paste delivered (tests/e2e/live.md)
set -euo pipefail

EVIDENCE_ARG=""
if [[ "${1:-}" == "--evidence" ]]; then
    EVIDENCE_ARG="${2:?--evidence needs a directory}"
    shift 2
fi

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
WORKSPACE_ROOT="$(cd "$REPO_ROOT/../.." && pwd)"
EVIDENCE="${EVIDENCE_ARG:-$WORKSPACE_ROOT/verification-archive/$(date +%Y-%m-%d)_Phase-2.4}"
mkdir -p "$EVIDENCE"
EVIDENCE="$(cd "$EVIDENCE" && pwd)"
RUNS="${COPPY_MEASURE_RUNS:-100}"
MODE="${1:-headless}"

TARGET_DIR="$("$SCRIPT_DIR/target-dir.sh")"
export CARGO_TARGET_DIR="$TARGET_DIR"
cd "$REPO_ROOT"
# §14 times the product, so the release profile; the search runs in the release test binary.
cargo build --release -p coppy --bin coppy
cargo build --release -p coppy-core --example coppy-fixture
APP_BIN="$TARGET_DIR/release/coppy"
FIXTURE_BIN="$TARGET_DIR/release/examples/coppy-fixture"
SCHEMA_DIR="$(dirname "$(find -L "$TARGET_DIR/release" -path '*coppy-*/out/schemas/gschemas.compiled' | head -1)")"
COMMIT="$(git -C "$REPO_ROOT" rev-parse --short HEAD)$(git -C "$REPO_ROOT" diff --quiet || echo '+dirty')"

conditions() {
    # Load, package temperature and the three busiest processes (another project's emulator once
    # doubled the fuzzy rows; the report must say what else was running).
    printf 'load=%s temp=%s top=%s' "$(cut -d' ' -f1-3 /proc/loadavg)" \
        "$(sensors 2>/dev/null | grep -F 'Package id 0:' | head -1 | sed -E 's/[[:space:]]+/ /g; s/\(.*//' || echo unavailable)" \
        "$(ps -eo pcpu=,comm= --sort=-pcpu | awk '$2 != "ps" && $2 != "awk" && $2 != "sort" {printf "%s %s%%; ", $2, $1; n++} n == 3 {exit}')"
}

TMP="$(mktemp -d -t coppy-measure.XXXXXX)"
trap 'rm -rf "$TMP"' EXIT
LABEL="headless"
[[ "$MODE" == "--live-paste" ]] && LABEL="live-paste"
RESULTS="$EVIDENCE/popup-measure-$LABEL.json"

if [[ "$MODE" == "--live-paste" ]]; then
    exec "$SCRIPT_DIR/measure-popup-live.sh" "$APP_BIN" "$SCHEMA_DIR" "$RUNS" "$RESULTS" "$COMMIT"
fi

TEST_BIN="$(cargo test --release -p coppy --bin coppy --no-run --message-format=json 2>/dev/null \
    | jq -r 'select(.profile.test == true) | .executable' | grep -v '^null$' | tail -n 1)"
[[ -x "$TEST_BIN" ]] || { echo "measure-popup: release test binary not built" >&2; exit 1; }

# §14's budgets hold on the typical history; the stress history (M1's adversarial mix) only has to
# stay interactive, P95 ≤ 100 ms (C-033).
DATA="$TMP/data"
"$FIXTURE_BIN" --dir "$DATA/coppy" --items 10000 --pins 20 --profile typical >/dev/null
STRESS="$TMP/stress"
"$FIXTURE_BIN" --dir "$STRESS/coppy" --items 10000 --pins 20 --profile stress >/dev/null
COND_START="$(conditions)"

cat >"$TMP/inner.sh" <<'INNER'
#!/usr/bin/env bash
set -euo pipefail
APP_BIN="$1" DATA="$2" RUNS="$3" OUT="$4" SAMPLER="$5"
TS=(gdbus call --session --dest io.github.smlblr.CoppyTestSource --object-path /io/github/smlblr/CoppyTestSource)
TSI=io.github.smlblr.CoppyTestSource1
APP_LOG="$OUT/app.log"
# On GNOME the panel icon is the extension's button (ADR-021): it exists once the bridge accepted the
# app's SetPanelIcon, which this monitor records, calls and error replies alike (TASK-3.4.5).
dbus-monitor --session "type='method_call',member='SetPanelIcon'" "type='method_return'" "type='error'" >"$OUT/panel-monitor.log" 2>&1 &
MONITOR_PID=$!
sleep 0.5
COPPY_HISTORY_SIZE=65535 COPPY_DEBUG_TIMING=1 XDG_DATA_HOME="$DATA" RUST_LOG=info "$APP_BIN" >"$APP_LOG" 2>&1 &
APP_PID=$!
trap 'kill -TERM "$APP_PID" "$MONITOR_PID" 2>/dev/null || true; wait "$APP_PID" 2>/dev/null || true' EXIT
for _ in $(seq 1 200); do grep -Fq 'bridge state: Ok' "$APP_LOG" && break; sleep 0.05; done
grep -Fq 'bridge state: Ok' "$APP_LOG" || { echo "app did not reach bridge state Ok" >&2; exit 1; }
# The panel button is asked for, and the bridge did not refuse, before any window is measured.
for _ in $(seq 1 100); do grep -q 'member=SetPanelIcon' "$OUT/panel-monitor.log" && break; sleep 0.1; done
grep -q 'member=SetPanelIcon' "$OUT/panel-monitor.log" || { echo "the app never asked the bridge for the panel icon" >&2; exit 1; }
sleep 1
# Replies are matched to the calls by (caller, serial): other errors on the bus are the shell's own noise.
python3 -I - "$OUT/panel-monitor.log" >"$OUT/panel-icon.txt" <<'PYM' || { echo "the bridge did not accept the panel icon: $(cat "$OUT/panel-icon.txt")" >&2; exit 1; }
import re, sys
calls, accepted, refused = {}, 0, 0
for line in open(sys.argv[1]):
    m = re.match(r"method call .*sender=(\S+) -> destination=\S+ serial=(\d+) .*member=SetPanelIcon", line)
    if m:
        calls[(m.group(1), m.group(2))] = True
        continue
    m = re.match(r"(method return|error) .*destination=(\S+) .*reply_serial=(\d+)", line)
    if m and (m.group(2), m.group(3)) in calls:
        if m.group(1) == "method return":
            accepted += 1
        else:
            refused += 1
print(f"calls={len(calls)} accepted={accepted} refused={refused}")
sys.exit(0 if calls and accepted and not refused else 1)
PYM

popup_shown() { "${TS[@]}" --method "$TSI.Layout" | grep -q 'coppy-popup'; }
toggle() { gdbus call --session --dest io.github.smlblr.Coppy --object-path /io/github/smlblr/Coppy --method io.github.smlblr.Coppy.App1.TogglePopup >/dev/null; }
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
WATCHER_JS="$REPO_ROOT/tests/support/sni-watcher.js"
"$SCRIPT_DIR/headless-shell.sh" --extension coppy-test-source@smlblr.github.io --log "$TMP/shell.log" \
    -- env GSETTINGS_SCHEMA_DIR="$SCHEMA_DIR" bash "$TMP/inner.sh" "$APP_BIN" "$DATA" "$RUNS" "$TMP" "$TMP/sampler.py"
cp "$TMP/app.log" "$EVIDENCE/measure-popup-app.log"

echo "== search compute per mode ($RUNS runs each, in-process on the fixture store)"
: >"$TMP/search.log"
: >"$TMP/search-stress.log"
for profile in typical stress; do
    store="$DATA/coppy"; log="$TMP/search.log"
    [[ "$profile" == stress ]] && { store="$STRESS/coppy"; log="$TMP/search-stress.log"; }
    for mode in exact regexp fuzzy mixed; do
        GSETTINGS_SCHEMA_DIR="$SCHEMA_DIR" "$SCRIPT_DIR/headless-shell.sh" --no-extension -- \
            env GSETTINGS_SCHEMA_DIR="$SCHEMA_DIR" COPPY_HISTORY_SIZE=65535 COPPY_DEBUG_TIMING=1 \
            COPPY_E2E_STORE="$store" COPPY_MEASURE_MODE="$mode" COPPY_MEASURE_RUNS="$RUNS" \
            COPPY_MEASURE_PROFILE="$profile" \
            "$TEST_BIN" --ignored --exact popup::loop_tests::popup_measure_search --nocapture --test-threads=1 \
            >>"$log" 2>&1
    done
done
# Criterion 2's negative: the same search without COPPY_DEBUG_TIMING logs no timing line.
"$SCRIPT_DIR/headless-shell.sh" --no-extension -- \
    env GSETTINGS_SCHEMA_DIR="$SCHEMA_DIR" COPPY_HISTORY_SIZE=65535 \
    COPPY_E2E_STORE="$DATA/coppy" COPPY_MEASURE_MODE=exact COPPY_MEASURE_RUNS=3 \
    "$TEST_BIN" --ignored --exact popup::loop_tests::popup_measure_search --nocapture --test-threads=1 \
    >"$TMP/search-off.log" 2>&1
cp "$TMP/search.log" "$EVIDENCE/measure-popup-search.log"
cp "$TMP/search-stress.log" "$EVIDENCE/measure-popup-search-stress.log"

echo "== OCR worker busy: fuzzy search and shortcut → first frame while it recognises the queued images"
IMAGES="$TMP/images"
mkdir -p "$IMAGES"
# Enough queued images that the worker is still recognising when the last measurement ends.
OCR_IMAGES="${COPPY_MEASURE_OCR_IMAGES:-800}"
for i in $(seq 1 "$OCR_IMAGES"); do
    gjs -m "$REPO_ROOT/tests/support/render-text.js" "$IMAGES/img-$(printf '%03d' "$i").png" 1920 1080 "OCR LOAD IMAGE $i OF $OCR_IMAGES"
done
OCR_DATA="$TMP/data-ocr"
FUZZY_DATA="$TMP/data-fuzzy"
"$FIXTURE_BIN" --dir "$OCR_DATA/coppy" --items 10000 --pins 20 --profile typical >/dev/null
"$FIXTURE_BIN" --dir "$FUZZY_DATA/coppy" --items 10000 --pins 20 --profile typical >/dev/null
READ_HIST_BIN="$TARGET_DIR/release/examples/read_history"
cargo build --release -p coppy-core --example read_history
cat >"$TMP/inner-ocr.sh" <<'INNER'
#!/usr/bin/env bash
set -euo pipefail
APP_BIN="$1" DATA="$2" RUNS="$3" OUT="$4" IMAGES="$5" READ_HIST="$6" TEST_BIN="$7" FUZZY_STORE="$8" TOTAL="$9"
TS=(gdbus call --session --dest io.github.smlblr.CoppyTestSource --object-path /io/github/smlblr/CoppyTestSource)
TSI=io.github.smlblr.CoppyTestSource1
APP_LOG="$OUT/app-ocr.log"
COPPY_HISTORY_SIZE=65535 COPPY_DEBUG_TIMING=1 XDG_DATA_HOME="$DATA" RUST_LOG=info "$APP_BIN" >"$APP_LOG" 2>&1 &
APP_PID=$!
trap 'kill -TERM "$APP_PID" 2>/dev/null || true; wait "$APP_PID" 2>/dev/null || true' EXIT
for _ in $(seq 1 200); do grep -Fq 'bridge state: Ok' "$APP_LOG" && break; sleep 0.05; done
grep -Fq 'bridge state: Ok' "$APP_LOG" || { echo "app did not reach bridge state Ok" >&2; exit 1; }
popup_shown() { "${TS[@]}" --method "$TSI.Layout" | grep -q 'coppy-popup'; }
toggle() { gdbus call --session --dest io.github.smlblr.Coppy --object-path /io/github/smlblr/Coppy --method io.github.smlblr.Coppy.App1.TogglePopup >/dev/null; }
wait_gone() { for _ in $(seq 1 200); do popup_shown || return 0; sleep 0.02; done; echo "popup did not close" >&2; exit 1; }

# Queue the images through the real capture path; each stays ocr_state 0 until the worker reaches it.
for f in "$IMAGES"/*.png; do
    "${TS[@]}" --method "$TSI.SetFile" image/png "$f" >/dev/null
    sleep 0.12
done
"$READ_HIST" wait_for_count "$DATA/coppy" "$TOTAL" 60 >/dev/null
queue() { "$READ_HIST" ocr "$DATA/coppy" | awk -F'\t' '$2==0{p++} $2==1{d++} END{print (p+0) " " (d+0)}'; }
echo "$(queue)" >"$OUT/ocr-queue-start"

# The wrappers took effect: the tesseract child runs at nice 19 and in the idle I/O class.
: >"$OUT/ocr-priority.txt"
for _ in $(seq 1 100); do
    pid="$(pgrep -x tesseract | head -n 1 || true)"
    if [[ -n "$pid" ]]; then
        echo "nice=$(ps -o ni= -p "$pid" | tr -d ' ') ionice=$(ionice -p "$pid")" >"$OUT/ocr-priority.txt"
        break
    fi
    sleep 0.1
done

# Fuzzy search compute in-process on its own copy of the typical fixture while the worker keeps going.
GSETTINGS_SCHEMA_DIR="$GSETTINGS_SCHEMA_DIR" COPPY_HISTORY_SIZE=65535 COPPY_DEBUG_TIMING=1 \
    COPPY_E2E_STORE="$FUZZY_STORE" COPPY_MEASURE_MODE=fuzzy COPPY_MEASURE_RUNS="$RUNS" COPPY_MEASURE_PROFILE=typical \
    "$TEST_BIN" --ignored --exact popup::loop_tests::popup_measure_search --nocapture --test-threads=1 \
    >"$OUT/search-busy.log" 2>&1
echo "$(queue)" >"$OUT/ocr-queue-mid"
: >"$OUT/first-frame-busy.txt"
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
    [[ -n "$ff" && -n "$t0" ]] || { echo "busy run $i: no first frame ($report)" >&2; exit 1; }
    echo "$i $t0 $ff $((ff - t0))" >>"$OUT/first-frame-busy.txt"
    toggle; wait_gone
    sleep 0.15
done
echo "$(queue)" >"$OUT/ocr-queue-end"
INNER
chmod +x "$TMP/inner-ocr.sh"
"$SCRIPT_DIR/headless-shell.sh" --extension coppy-test-source@smlblr.github.io --log "$TMP/shell-ocr.log" \
    -- env GSETTINGS_SCHEMA_DIR="$SCHEMA_DIR" bash "$TMP/inner-ocr.sh" \
    "$APP_BIN" "$OCR_DATA" "$RUNS" "$TMP" "$IMAGES" "$READ_HIST_BIN" "$TEST_BIN" "$FUZZY_DATA/coppy" "$((10020 + OCR_IMAGES))"
cp "$TMP/app-ocr.log" "$EVIDENCE/measure-popup-app-ocr.log"

echo "== OCR cost per image: tesseract as the worker runs it (nice 19, ionice idle, eng+tur), 10 runs each"
for size in 1080 2160; do
    width=$((size * 16 / 9))
    gjs -m "$REPO_ROOT/tests/support/render-text.js" "$TMP/ocr-$size.png" "$width" "$size" "COPPY OCR CANARY 2026"
    : >"$TMP/ocr-cost-$size.txt"
    for _ in $(seq 1 10); do
        /usr/bin/time -f '%e %U %S' -o "$TMP/ocr-time" nice -n 19 ionice -c3 tesseract - - -l eng+tur <"$TMP/ocr-$size.png" >/dev/null 2>&1
        cat "$TMP/ocr-time" >>"$TMP/ocr-cost-$size.txt"
    done
done

echo "== StatusNotifierItem fallback (no bridge: KDE, GNOME without the extension): idle CPU with the item registered"
cat >"$TMP/inner-sni.sh" <<'INNER'
#!/usr/bin/env bash
set -euo pipefail
APP_BIN="$1" DATA="$2" OUT="$3" SAMPLER="$4"
gjs -m "$WATCHER_JS" "$OUT/watcher.log" >/dev/null 2>&1 &
WATCHER_PID=$!
for _ in $(seq 1 100); do
    [[ "$(gdbus call --session --dest org.freedesktop.DBus --object-path /org/freedesktop/DBus \
        --method org.freedesktop.DBus.NameHasOwner org.kde.StatusNotifierWatcher 2>/dev/null)" == "(true,)" ]] && break
    sleep 0.05
done
COPPY_HISTORY_SIZE=65535 COPPY_DEBUG_TIMING=1 XDG_DATA_HOME="$DATA" RUST_LOG=info "$APP_BIN" >"$OUT/app-sni.log" 2>&1 &
APP_PID=$!
trap 'kill -TERM "$APP_PID" "$WATCHER_PID" 2>/dev/null || true; wait "$APP_PID" 2>/dev/null || true' EXIT
for _ in $(seq 1 200); do grep -Fq 'bridge state: Missing' "$OUT/app-sni.log" && break; sleep 0.05; done
for _ in $(seq 1 100); do [[ -s "$OUT/watcher.log" ]] && break; sleep 0.1; done
[[ "$(wc -l <"$OUT/watcher.log" 2>/dev/null || echo 0)" == 1 ]] || { echo "the watcher saw no single RegisterStatusNotifierItem" >&2; exit 1; }
gdbus call --session --dest "$(head -n 1 "$OUT/watcher.log")" --object-path /StatusNotifierItem \
    --method org.freedesktop.DBus.Properties.Get org.kde.StatusNotifierItem IconName >"$OUT/icon-info" 2>&1 \
    || { echo "the panel icon item does not answer: $(cat "$OUT/icon-info")" >&2; exit 1; }
sleep 20
python3 -I "$SAMPLER" "$APP_PID" 60 >"$OUT/idle-sni.json"
INNER
"$FIXTURE_BIN" --dir "$TMP/data-sni/coppy" --items 10000 --pins 20 --profile typical >/dev/null
"$SCRIPT_DIR/headless-shell.sh" --no-extension --log "$TMP/shell-sni.log" \
    -- env GSETTINGS_SCHEMA_DIR="$SCHEMA_DIR" WATCHER_JS="$WATCHER_JS" bash "$TMP/inner-sni.sh" \
    "$APP_BIN" "$TMP/data-sni" "$TMP" "$TMP/sampler.py"
COND_END="$(conditions)"

TESSERACT_VERSION="$(tesseract --version 2>&1 | head -n 1)"
python3 -I - "$TMP" "$RESULTS" "$COMMIT" "$RUNS" "$COND_START" "$COND_END" "$TESSERACT_VERSION" "${LANGUAGE:-}" <<'PY'
import json, re, sys
tmp, out, commit, runs, cond_start, cond_end, tesseract_version, language = sys.argv[1:9]
ff = [line.split() for line in open(f"{tmp}/first-frame.txt")]
def searches(path):
    out = {}
    for line in open(path):
        m = re.search(r"timing search compute.*mode=(\w+).*us=(\d+)", line)
        if m:
            out.setdefault(m.group(1).lower(), []).append(int(m.group(2)) / 1000)
    return out
def times(path):
    return [[float(v) for v in line.split()] for line in open(path) if line.strip()]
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
    "icon": dict(kv.split("=") for kv in open(f"{tmp}/panel-icon.txt").read().split()),
    "sni": {"registered": len(open(f"{tmp}/watcher.log").read().split()),
            "answer": open(f"{tmp}/icon-info").read().strip(),
            "idle": json.load(open(f"{tmp}/idle-sni.json"))},
    "locale": language or "English (no LANGUAGE)",
    "busy": {
        "first_frame_ms": [int(line.split()[3]) / 1000 for line in open(f"{tmp}/first-frame-busy.txt")],
        "fuzzy_ms": searches(f"{tmp}/search-busy.log").get("fuzzy", []),
        "queue": {n: open(f"{tmp}/ocr-queue-{n}").read().split() for n in ("start", "mid", "end")},
        "priority": open(f"{tmp}/ocr-priority.txt").read().strip(),
    },
    "ocr_cost": {"tesseract": tesseract_version,
                 "1080p": times(f"{tmp}/ocr-cost-1080.txt"), "4k": times(f"{tmp}/ocr-cost-2160.txt")},
}, open(out, "w"), indent=1)
PY
python3 -I "$SCRIPT_DIR/popup-performance-report.py" "$EVIDENCE"
