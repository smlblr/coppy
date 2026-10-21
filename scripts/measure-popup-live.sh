#!/usr/bin/env bash
# Return → paste delivered on the live GNOME 50 session (§14, TASK-2.4.2), called by
# measure-popup.sh --live-paste. Keys go through tests/e2e/live-drive.js; before every Alt+Return
# the app's own log must name the gedit window this script started as the target, or the run stops.
set -euo pipefail
APP_BIN="$1" SCHEMA_DIR="$2" RUNS="$3" RESULTS="$4" COMMIT="$5"
SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
EVIDENCE="$(dirname "$RESULTS")"

pgrep -x linuxxy >/dev/null && { echo "measure-popup-live: linuxxy is already running" >&2; exit 1; }
diff -rq -x gschemas.compiled "$REPO_ROOT/gnome-extension/linuxxy@smlblr.github.io" \
    "$HOME/.local/share/gnome-shell/extensions/linuxxy@smlblr.github.io" >/dev/null \
    || { echo "measure-popup-live: the installed extension differs from the repo" >&2; exit 1; }

TMP="$(mktemp -d -t linuxxy-live.XXXXXX)"
APP_LOG="$EVIDENCE/live-paste-app.log"
APP_PID="" GEDIT_PID="" DRIVER_PID=""
cleanup() {
    [[ -n "$DRIVER_PID" ]] && { echo quit >&"${DRV[1]}" 2>/dev/null || true; kill "$DRIVER_PID" 2>/dev/null || true; }
    [[ -n "$GEDIT_PID" ]] && kill -TERM "$GEDIT_PID" 2>/dev/null || true
    [[ -n "$APP_PID" ]] && kill -TERM "$APP_PID" 2>/dev/null || true
    rm -rf "$TMP"
}
trap cleanup EXIT

cond() { printf 'load=%s temp=%s' "$(cut -d' ' -f1-3 /proc/loadavg)" "$(sensors 2>/dev/null | grep -F 'Package id 0:' | head -1 | sed -E 's/[[:space:]]+/ /g; s/\(.*//')"; }
COND_START="$(cond)"

GSETTINGS_SCHEMA_DIR="$SCHEMA_DIR" XDG_DATA_HOME="$TMP/data" LINUXXY_DEBUG_TIMING=1 \
    RUST_LOG=info,linuxxy=debug "$APP_BIN" >"$APP_LOG" 2>&1 &
APP_PID=$!
for _ in $(seq 1 200); do grep -Fq 'bridge state: Ok' "$APP_LOG" && break; sleep 0.05; done
grep -Fq 'bridge state: Ok' "$APP_LOG" || { echo "app did not reach bridge state Ok" >&2; exit 1; }

# With paste-by-default on, Return pastes and Alt+Return only copies (§5.7, C-023).
PASTE="combo Alt+Return"
[[ "$(GSETTINGS_SCHEMA_DIR="$SCHEMA_DIR" gsettings get io.github.smlblr.Linuxxy paste-by-default)" == true ]] && PASTE="tap Return"
CANARY="linuxxy-paste-canary"
wl-copy "$CANARY"
sleep 1

: >"$TMP/target.txt"
gedit --standalone "$TMP/target.txt" >/dev/null 2>&1 &
GEDIT_PID=$!
sleep 3

coproc DRV { gjs -m "$REPO_ROOT/tests/e2e/live-drive.js"; }
DRIVER_PID=$DRV_PID
drive() {
    local reply
    echo "$1" >&"${DRV[1]}"
    read -r reply <&"${DRV[0]}"
    [[ "$reply" == ok* ]] || { echo "driver: $1 → $reply" >&2; exit 1; }
}
read -r ready <&"${DRV[0]}"
echo "driver $ready"
drive "shot $EVIDENCE/live-paste-before.png"

count() { grep -c "$1" "$APP_LOG" || true; }
for i in $(seq 1 "$RUNS"); do
    before_short="$(count 'shortcut event received')"
    before_paste="$(count 'timing paste')"
    drive "combo Alt+v"
    for _ in $(seq 1 100); do [[ "$(count 'shortcut event received')" -gt "$before_short" ]] && break; sleep 0.02; done
    target="$(grep 'shortcut event received' "$APP_LOG" | tail -1)"
    if [[ "$target" != *'app_id: "org.gnome.gedit"'* ]]; then
        drive "tap Escape"
        echo "run $i: the focused window is not the gedit this script started: $target" >&2
        exit 1
    fi
    drive "sleep 250"
    drive "$PASTE"
    for _ in $(seq 1 150); do [[ "$(count 'timing paste')" -gt "$before_paste" ]] && break; sleep 0.02; done
    drive "sleep 250"
done
drive "shot $EVIDENCE/live-paste-after.png"
# "pasted" means the keys were sent; what reached gedit is what it saves. Alt+V then Escape names the
# focused window in the app log before Ctrl+S goes anywhere.
before_short="$(count 'shortcut event received')"
drive "combo Alt+v"
for _ in $(seq 1 100); do [[ "$(count 'shortcut event received')" -gt "$before_short" ]] && break; sleep 0.02; done
drive "tap Escape"
drive "sleep 300"
DELIVERED=-1
if grep 'shortcut event received' "$APP_LOG" | tail -1 | grep -q 'app_id: "org.gnome.gedit"'; then
    drive "combo Ctrl+s"
    drive "sleep 800"
    DELIVERED="$(grep -o "$CANARY" "$TMP/target.txt" | wc -l)"
fi
COND_END="$(cond)"

python3 -I - "$APP_LOG" "$RESULTS" "$COMMIT" "$COND_START" "$COND_END" "$RUNS" "$DELIVERED" <<'PY'
import json, re, sys
log, out, commit, c0, c1, runs, delivered = sys.argv[1:8]
spans, results = [], {}
for line in open(log):
    m = re.search(r"timing paste.*result=(\w+).*us=(\d+)", line)
    if m:
        results[m.group(1)] = results.get(m.group(1), 0) + 1
        if m.group(1) == "Pasted":
            spans.append(int(m.group(2)) / 1000)
json.dump({"where": "live GNOME 50 (this machine), release build, gedit, Alt+V then the paste key", "commit": commit,
           "conditions": [c0, c1], "paste_ms": spans, "results": results, "runs": int(runs),
           "delivered": int(delivered),
           "target": "gedit (GTK 3), started and stopped by the script"}, open(out, "w"), indent=1)
if len(spans) != int(runs):
    sys.exit(f"only {len(spans)} of {runs} runs answered pasted: {results}")
PY
python3 -I "$SCRIPT_DIR/popup-performance-report.py" "$EVIDENCE"
