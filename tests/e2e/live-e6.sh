#!/usr/bin/env bash
# E6 on the live GNOME 50 session (PROJECT-PLAN §17.2/§17.3, TASK-2.4.1, tests/e2e/live.md): for each
# installed matrix app, a fresh window this script starts (and later stops by its PID), a canary
# copied with wl-copy, Alt+V → the canary's first word → Alt+Return. Before Alt+Return the app's own
# log must name that app as the target; otherwise Escape closes the popup and the row is skipped.
# Usage: live-e6.sh [row ...]   (rows: texteditor gedit firefox chrome code writer ptyxis terminal xterm files)
set -euo pipefail
SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"
WORKSPACE_ROOT="$(cd "$REPO_ROOT/../.." && pwd)"
EVIDENCE="$WORKSPACE_ROOT/verification-archive/$(date +%Y-%m-%d)_Phase-2.4/live"
mkdir -p "$EVIDENCE"
TABLE="$EVIDENCE/e6-matrix.md"
APP_BIN="${LINUXXY_APP_BIN:-$("$REPO_ROOT/scripts/target-dir.sh")/release/linuxxy}"
SCHEMA_DIR="$(dirname "$(find -L "$("$REPO_ROOT/scripts/target-dir.sh")/release" -path '*linuxxy-*/out/schemas/gschemas.compiled' | head -1)")"
# With paste-by-default on, Return pastes and Alt+Return only copies (§5.7, C-023).
if [[ "$(GSETTINGS_SCHEMA_DIR="$SCHEMA_DIR" gsettings get io.github.smlblr.Linuxxy paste-by-default)" == true ]]; then
    PASTE_KEYS="Return"
else
    PASTE_KEYS="Alt+Return"
fi
ROWS=("$@")
[[ ${#ROWS[@]} -gt 0 ]] || ROWS=(texteditor gedit firefox chrome code writer ptyxis terminal xterm files)

pgrep -x linuxxy >/dev/null && { echo "live-e6: linuxxy is already running" >&2; exit 1; }
diff -rq -x gschemas.compiled "$REPO_ROOT/gnome-extension/linuxxy@smlblr.github.io" \
    "$HOME/.local/share/gnome-shell/extensions/linuxxy@smlblr.github.io" >/dev/null \
    || { echo "live-e6: the installed extension differs from the repo" >&2; exit 1; }

WORK="$HOME/linuxxy-e6-tmp"   # under $HOME: the Firefox snap cannot read the host's /tmp
rm -rf "$WORK"
mkdir -p "$WORK"
APP_LOG="$EVIDENCE/e6-app.log"
APP_PID="" TARGET_PID="" DRIVER_PID=""
cleanup() {
    [[ -n "$TARGET_PID" ]] && kill -TERM -- "-$TARGET_PID" 2>/dev/null || true
    [[ -n "$DRIVER_PID" ]] && kill "$DRIVER_PID" 2>/dev/null || true
    [[ -n "$APP_PID" ]] && kill -TERM "$APP_PID" 2>/dev/null || true
    rm -rf "$WORK"
}
trap cleanup EXIT

GSETTINGS_SCHEMA_DIR="$SCHEMA_DIR" XDG_DATA_HOME="$WORK/data" RUST_LOG=info,linuxxy=debug \
    "$APP_BIN" >"$APP_LOG" 2>&1 &
APP_PID=$!
for _ in $(seq 1 200); do grep -Fq 'bridge state: Ok' "$APP_LOG" && break; sleep 0.05; done
grep -Fq 'bridge state: Ok' "$APP_LOG" || { echo "app did not reach bridge state Ok" >&2; exit 1; }

coproc DRV { gjs -m "$SCRIPT_DIR/live-drive.js"; }
DRIVER_PID=$DRV_PID
read -r _ready <&"${DRV[0]}"
drive() {
    local reply
    echo "$1" >&"${DRV[1]}"
    read -r reply <&"${DRV[0]}"
    [[ "$reply" == ok* ]] || { echo "driver: $1 → $reply" >&2; return 1; }
}
count() { grep -c "$1" "$APP_LOG" || true; }

{
    echo "# E6 — live paste matrix, GNOME 50 — $(date -Iseconds)"
    echo
    echo "App \`$(git -C "$REPO_ROOT" rev-parse --short HEAD)\` (release); keys Alt+V → query → $PASTE_KEYS; combos and results from the app log; screenshot per row."
    echo
    echo "| App | Target (app id / WM class) | Combo | Result | Screenshot |"
    echo "|---|---|---|---|---|"
} >"$TABLE"

# Alt+V then Escape: the app log names the focused window without anything reaching it.
probe_focus() {
    local before
    before="$(count 'shortcut event received')"
    drive "combo Alt+v"
    for _ in $(seq 1 100); do [[ "$(count 'shortcut event received')" -gt "$before" ]] && break; sleep 0.03; done
    drive "tap Escape"
    drive "sleep 300"
    grep 'shortcut event received' "$APP_LOG" | tail -1 | grep -qiE "$1"
}

# setsid: each app gets its own process group, stopped as a whole afterwards.
launch() {
    setsid "$@" >/dev/null 2>&1 &
    TARGET_PID=$!
}

row() {
    local name="$1" expect="$2" wait_s="$3" word="lnx${1}canary"
    shift 3
    if [[ "$name" == files ]]; then
        mkdir -p "$WORK/src" "$WORK/dst"
        echo "e6 files row" >"$WORK/src/$word.txt"
        printf 'file://%s/src/%s.txt\r\n' "$WORK" "$word" | wl-copy -t text/uri-list
    else
        wl-copy "$word pasted by linuxxy"
    fi
    sleep 1
    launch "$@"
    sleep "$wait_s"
    if [[ "$name" == code ]]; then
        # First start shows a modal "Welcome to VS Code"; dismiss it once the target is verified.
        probe_focus "$expect" && drive "tap Escape" && drive "sleep 800"
    fi
    local before_short before_paste target outcome combo shot
    before_short="$(count 'shortcut event received')"
    before_paste="$(count 'paste delivery')"
    drive "combo Alt+v"
    for _ in $(seq 1 100); do [[ "$(count 'shortcut event received')" -gt "$before_short" ]] && break; sleep 0.03; done
    target="$(grep 'shortcut event received' "$APP_LOG" | tail -1 | sed -nE 's/.*app_id: "([^"]*)", wm_class: "([^"]*)".*/\1 \/ \2/p')"
    shot="$EVIDENCE/e6-$name.png"
    if ! grep -qiE "$expect" <<<"$target"; then
        drive "tap Escape"
        echo "| $name | $target | — | skipped: the focused window was not the app this row started | — |" >>"$TABLE"
    else
        drive "sleep 300"
        drive "type $word"
        drive "sleep 600"
        if [[ "$PASTE_KEYS" == Return ]]; then drive "tap Return"; else drive "combo Alt+Return"; fi
        for _ in $(seq 1 150); do [[ "$(count 'paste delivery')" -gt "$before_paste" ]] && break; sleep 0.03; done
        outcome="$(grep 'paste delivery' "$APP_LOG" | tail -1 | sed -nE 's/.*outcome=([^ ]*) combo=([^ ]*).*/\1 \2/p')"
        sleep 1.5
        drive "shot $shot"
        local result="${outcome% *}" note=""
        if [[ "$name" == files ]]; then
            [[ -f "$WORK/dst/$word.txt" ]] && note=" — file copied into the target folder" || note=" — no file in the target folder"
        fi
        echo "| $name | $target | ${outcome#* } | $result$note | \`live/$(basename "$shot")\` |" >>"$TABLE"
    fi
    if [[ "$name" == firefox ]]; then
        # The Firefox snap accepts signals only from its own snap: close its window instead.
        probe_focus "$expect" && drive "combo Ctrl+Shift+w" && drive "sleep 1200" && drive "tap Return"
    fi
    kill -TERM -- "-$TARGET_PID" 2>/dev/null || true
    # Electron and LibreOffice re-parent their processes: stop everything on this run's paths.
    for pid in $(ps -o pid=,args= -u "$USER" | grep -F "$WORK/" | grep -v -e grep -e live-e6 | awk '{print $1}'); do
        kill "$pid" 2>/dev/null || true
    done
    [[ -f "$WORK/gt.pid" ]] && { kill -HUP "$(cat "$WORK/gt.pid")" 2>/dev/null || true; rm -f "$WORK/gt.pid"; }
    sleep 1.5
    kill -KILL -- "-$TARGET_PID" 2>/dev/null || true
    TARGET_PID=""
    sleep 1
}

for r in "${ROWS[@]}"; do
    case "$r" in
        texteditor) row texteditor 'TextEditor' 3 gnome-text-editor --standalone "$WORK/te.txt" ;;
        gedit) row gedit 'gedit' 3 gedit --standalone "$WORK/gedit.txt" ;;
        firefox)
            mkdir -p "$WORK/ff"
            printf 'user_pref("browser.aboutwelcome.enabled", false);\nuser_pref("browser.startup.homepage_override.mstone", "ignore");\nuser_pref("datareporting.policy.dataSubmissionPolicyBypassNotification", true);\n' >"$WORK/ff/user.js"
            row firefox 'firefox' 8 firefox --new-instance --profile "$WORK/ff" about:blank ;;
        chrome) row chrome 'chrome' 6 google-chrome --user-data-dir="$WORK/gc" --no-first-run --no-default-browser-check about:blank ;;
        code) : >"$WORK/code.txt"; row code 'code' 8 code --user-data-dir "$WORK/vsc" --extensions-dir "$WORK/vsce" --new-window --wait "$WORK/code.txt" ;;
        writer) row writer 'office|writer' 10 soffice -env:UserInstallation="file://$WORK/lo" --norestore --nologo --writer ;;
        ptyxis) row ptyxis 'ptyxis' 3 ptyxis --new-window -- bash --norc --noprofile ;;
        # The window belongs to gnome-terminal-server; stopping the shell inside closes it.
        terminal) row terminal 'terminal' 3 gnome-terminal -- bash -c "echo \$\$ >'$WORK/gt.pid'; exec bash --norc --noprofile" ;;
        xterm) row xterm 'xterm' 2 xterm -xrm 'XTerm*selectToClipboard: true' -e bash --norc --noprofile ;;
        files) row files 'nautilus' 4 nautilus --new-window "$WORK/dst" ;;
        *) echo "unknown row $r" >&2 ;;
    esac
done
echo quit >&"${DRV[1]}"
cat "$TABLE"
