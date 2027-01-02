#!/usr/bin/env bash
# The CLI against a running app (PROJECT-PLAN §5.12, §17.2; TASK-3.4.4): every command and every
# exit code 0–6 with the command that produced it (5 is cited from the integration tests), on the
# typical fixture plus an image, a file and an over-1-MiB item. The extension is the real one, so
# `select` goes through the bridge; key delivery of `--paste` is live (a headless shell has none).
set -euo pipefail
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
source "$SCRIPT_DIR/lib.sh"

TMP_DIR="$(mktemp -d -t coppy-cli.XXXXXX)"
APP_PID=""
XTERM_PID=""
cleanup() { [[ -z "$XTERM_PID" ]] || kill "$XTERM_PID" 2>/dev/null || true; stop_app "$APP_PID"; settings_restore; rm -rf "$TMP_DIR"; }
trap cleanup EXIT
fail() { echo "CLI FAILED: $1" >&2; exit 1; }

RESULTS="$ARCHIVE_DIR/cli-result.md"
ON_KDE=""
[[ "${COPPY_DESKTOP:-gnome}" != kde ]] || ON_KDE=1
[[ -n "$ON_KDE" ]] || SHELL_LOG="${COPPY_SHELL_LOG:?the flow runs inside headless-shell.sh}"
printf '# CLI end to end — %s\n\n| command | exit | stdout | stderr |\n|---|---|---|---|\n' "$(date -Iseconds)" >"$RESULTS"
DATA="$TMP_DIR/data"
STORE="$DATA/coppy"
CODES_SEEN=""

# cli NAME EXPECTED_EXIT ARGS… — runs the binary, records its exit code, stdout and stderr; the
# files are $TMP_DIR/NAME.{out,err}. An exit code other than EXPECTED_EXIT fails the flow.
cli() {
    local name="$1" want="$2" code=0
    shift 2
    "$APP_BIN" "$@" >"$TMP_DIR/$name.out" 2>"$TMP_DIR/$name.err" || code=$?
    local out err
    out="$(head -c 60 "$TMP_DIR/$name.out" | tr -d '\0' | tr '\n\t' '  ')"
    err="$(head -c 90 "$TMP_DIR/$name.err" | tr '\n\t' '  ')"
    printf '| `coppy %s` | %s | %s bytes `%s` | `%s` |\n' "$*" "$code" "$(stat -c %s "$TMP_DIR/$name.out")" "$out" "$err" >>"$RESULTS"
    [[ "$code" == "$want" ]] || fail "coppy $* exited $code, expected $want (stderr: $(cat "$TMP_DIR/$name.err"))"
    CODES_SEEN="$CODES_SEEN $code"
}

[[ -x "$FIXTURE_BIN" ]] || fail "coppy-fixture not built"
"$FIXTURE_BIN" --dir "$STORE" --items 50 --pins 3 --profile typical >/dev/null
BASE="$("$READ_HIST_BIN" count "$STORE")"
[[ "$(gsettings get io.github.smlblr.Coppy clear-on-quit)" == "false" ]] || fail "clear-on-quit is on: a stop would empty the store"
settings_set suppress-clear-alert false
settings_set cli-paste true
if [[ -n "$ON_KDE" ]]; then
    kde_services
    WATCH="$TMP_DIR/watch"
    kde_watch "$WATCH"
    export COPPY_KWIN_SCRIPT="$REPO_ROOT/packaging/kwin/coppy.js"
    # KWin lets the app press keys when its .desktop file names this build (C-113).
    sed "s#^Exec=/usr/bin/coppy\$#Exec=$APP_BIN#" "$REPO_ROOT/crates/app/data/io.github.smlblr.Coppy.desktop" \
        >"$XDG_DATA_HOME/applications/io.github.smlblr.Coppy.desktop"
fi
# On KDE after the script's Hello, the last step of the start: a copy the still starting app reads too late is lost.
if [[ -n "$ON_KDE" ]]; then
    settings_set welcome-shown true
    APP_READY_LINE="kwin script: running"
fi
APP_PID="$(start_app "$DATA" "$TMP_DIR/app.log")"

# An image, a file list and an item larger than 1 MiB, copied through the real capture path.
make_png 64 48 "$TMP_DIR/cli-image.png"
set_clipboard_file "image/png" "$TMP_DIR/cli-image.png"
printf 'cli-file' >"$TMP_DIR/cli-target.txt"
sleep 0.3
set_clipboard_text "text/uri-list" "file://$TMP_DIR/cli-target.txt"
sleep 0.3
python3 -I -c "import sys; sys.stdout.write('L' * (1024 * 1024 + 512))" >"$TMP_DIR/large.txt"
set_clipboard_file "text/plain;charset=utf-8" "$TMP_DIR/large.txt"
COUNT=$((BASE + 3))
wait_for_count "$STORE" "$COUNT" || { tail -n 20 "$TMP_DIR/app.log" >&2; fail "the three extra items were not stored"; }

# Find the display number of the item whose first stored type is MIME (get N --json is the index).
number_of() {
    local mime="$1" n
    for n in $(seq 1 "$COUNT"); do
        if "$APP_BIN" get "$n" --json 2>/dev/null | jq -e --arg m "$mime" '.types | index($m)' >/dev/null 2>&1; then
            echo "$n"
            return 0
        fi
    done
    return 1
}
IMG_N="$(number_of image/png)" || fail "no image item in the list"
FILE_N="$(number_of text/uri-list)" || fail "no file item in the list"
LARGE_N=""
for n in $(seq 1 "$COUNT"); do
    if [[ "$("$APP_BIN" get "$n" --json 2>/dev/null | jq -r '.title' | head -c 12)" == LLLLLLLLLLLL ]]; then LARGE_N="$n"; break; fi
done
[[ -n "$LARGE_N" ]] || fail "no oversized item in the list"
printf '\nimage item N=%s, file item N=%s, oversized item N=%s of %s\n\n' "$IMG_N" "$FILE_N" "$LARGE_N" "$COUNT" >>"$RESULTS"

# --- toggle ----------------------------------------------------------------------------------
popup_rect() { ts_call Layout | tr ';' '\n' | sed -e 's/^ *//' -e 's/ *$//' | sed -n 's/^window=coppy-popup|//p' | head -n1 | cut -d'|' -f1; }
if [[ -n "$ON_KDE" ]]; then
    popup_rect() { jq -rs 'map(select(.app == "coppy" and .layer == 3 and (.event | IN("added", "removed")))) | last | select(.event == "added") | .frame | tostring' "$WATCH"; }
fi
cli toggle 0 toggle
for _ in $(seq 1 100); do [[ -n "$(popup_rect)" ]] && break; sleep 0.05; done
[[ -n "$(popup_rect)" ]] || fail "toggle did not open the popup"
cli toggle2 0 toggle
for _ in $(seq 1 100); do [[ -z "$(popup_rect)" ]] && break; sleep 0.05; done
[[ -z "$(popup_rect)" ]] || fail "the second toggle did not close the popup"

# --- get ---------------------------------------------------------------------------------------
cli get_first 0 get
FIRST_TITLE="$("$APP_BIN" get 1 --json | jq -r '.title')"
TYPES="$(store_types "$STORE")"
FIRST_ID="$(awk -F'\t' -v t="$FIRST_TITLE" '$4 == t { print $1; exit }' <<<"$TYPES")"
[[ -n "$FIRST_ID" ]] || fail "the first item (\"$FIRST_TITLE\") is not in the store"
"$READ_HIST_BIN" read "$STORE" "$FIRST_ID" "text/plain;charset=utf-8" >"$TMP_DIR/first.expected"
cmp "$TMP_DIR/first.expected" "$TMP_DIR/get_first.out" || fail "get printed other bytes than the stored text (no added newline)"
cli get_image 0 get "$IMG_N"
[[ "$(cat "$TMP_DIR/get_image.out")" == "$("$APP_BIN" get "$IMG_N" --json | jq -r '.title')" ]] || fail "get of an image does not print its title"
IMG_ID="$(awk -F'\t' '$5 ~ /image\/png/ { print $1; exit }' <<<"$TYPES")"
cli get_mime 0 get "$IMG_N" --mime image/png
"$READ_HIST_BIN" read "$STORE" "$IMG_ID" image/png >"$TMP_DIR/image.expected"
cmp "$TMP_DIR/image.expected" "$TMP_DIR/get_mime.out" || fail "get --mime image/png differs from the stored blob"
cli get_json 0 get 1 --json
jq -e '.title and (.types | type == "array") and (.number_of_copies | type == "number")
       and (.first_copied_at | test("^[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9:.]+Z$"))
       and (.last_copied_at | test("Z$")) and has("application") and has("pin")
       and (.first_copied_at | startswith("1970") | not) and (.number_of_copies >= 1)' "$TMP_DIR/get_json.out" >/dev/null \
    || fail "get --json is not the documented object: $(cat "$TMP_DIR/get_json.out")"
# A type the item does not hold is NotFound (3), never an empty success.
cli get_wrong_mime 3 get 1 --mime image/png
PIN_FIRST="$(jq -r '.pin' "$TMP_DIR/get_json.out")"
[[ "$PIN_FIRST" =~ ^[a-z]$ ]] || fail "item 1 (pinned) has pin \"$PIN_FIRST\", expected a letter"
# A reader that stops early is not an error (TASK-3.1.3-R3): no panic, exit 0.
set +e
"$APP_BIN" get 1 --json | head -c 1 >/dev/null
EARLY=${PIPESTATUS[0]}
set -e
[[ "$EARLY" == 0 ]] || fail "coppy get --json | head -c 1 exited $EARLY, expected 0"
echo "- \`coppy get 1 --json | head -c 1\`: exit $EARLY (a closed pipe is not a failure)" >>"$RESULTS"
cli get_json_unpinned 0 get "$IMG_N" --json
[[ "$(jq -r '.pin' "$TMP_DIR/get_json_unpinned.out")" == "null" ]] || fail "an unpinned item's pin is not null"

# --- select ------------------------------------------------------------------------------------
BEFORE="$("$READ_HIST_BIN" count "$STORE")"
CLIPBOARD_BEFORE="$(ts_call ReadClipboard 'text/plain;charset=utf-8' | sha256sum)"
cli select_text 0 select 1
[[ "$(cat "$TMP_DIR/select_text.out")" == *"$FIRST_TITLE"* ]] || fail "select did not print the title"
sleep 1
SELECTED_BYTES="$(ts_call ReadClipboard 'text/plain;charset=utf-8')"
[[ "$SELECTED_BYTES" != "([],)" && -n "$SELECTED_BYTES" ]] || fail "the clipboard is empty after select: $SELECTED_BYTES"
# The 1 MiB item copied above is still there if select wrote nothing.
[[ "$(ts_call ReadClipboard 'text/plain;charset=utf-8' | sha256sum)" != "$CLIPBOARD_BEFORE" ]] || fail "select 1 left the clipboard as it was"
AFTER="$("$READ_HIST_BIN" count "$STORE")"
[[ "$BEFORE" == "$AFTER" ]] || fail "select changed the item count $BEFORE → $AFTER (the echo must merge, §5.2)"
echo "- select 1: clipboard written, count $BEFORE → $AFTER" >>"$RESULTS"

if [[ -n "$ON_KDE" ]]; then
    KDE_WINDOW_TIMES=1 "$(find_bin kde-window)" org.example.CliTarget 700 400 >"$TMP_DIR/target" 2>/dev/null &
    XTERM_PID=$!
    for _ in $(seq 1 100); do grep -qx focus=true "$TMP_DIR/target" && break; sleep 0.05; done
    grep -qx focus=true "$TMP_DIR/target" || fail "the paste target never had the focus"
    sleep 0.3
    cli select_paste 0 select 1 --paste
    for _ in $(seq 1 100); do grep -q '^text=.' "$TMP_DIR/target" && break; sleep 0.05; done
    PASTED="$(grep '^text=.' "$TMP_DIR/target" | tail -n 1 | cut -c6-)"
    [[ -n "$PASTED" && "$(head -n 1 "$TMP_DIR/first.expected")" == "$PASTED"* ]] || fail "--paste put \"$PASTED\" into the window"
    echo "- select 1 --paste: the window got the item's text" >>"$RESULTS"
    # KWin's clipboard has no 1 MiB limit for the CLI, unlike the extension's bridge (C-114).
    cli select_large 0 select "$LARGE_N"
else
# A focused window for --paste to target: an xterm, focused by putting the pointer over it (sloppy focus).
xterm -T cli-paste-target -e sleep 300 >/dev/null 2>&1 &
XTERM_PID=$!
XRECT=""
for _ in $(seq 1 100); do
    XRECT="$(ts_call Layout | tr ';' '\n' | sed -e 's/^ *//' | sed -n 's/^window=cli-paste-target|//p' | head -n1 | cut -d'|' -f1)"
    [[ -n "$XRECT" ]] && break
    sleep 0.1
done
[[ -n "$XRECT" ]] || fail "the paste target window never appeared"
XPOS="${XRECT%%x*}"
XSIZE="${XRECT##*,}"
ts_call WarpPointer "$(( ${XPOS%%,*} + ${XSIZE%%x*} / 2 ))" "$(( ${XPOS##*,} + ${XRECT##*x} / 2 ))" >/dev/null
# 46 and 48 do not focus a window the pointer was moved onto in a headless shell (TASK-4.3.3).
[[ "${COPPY_SHELL_MAJOR:-50}" -ge 50 ]] || ts_call FocusWindow cli-paste-target >/dev/null
sleep 1
PASTES_BEFORE="$(grep -c 'timing ReturnFocusAndPaste' "$SHELL_LOG" 2>/dev/null || true)"
cli select_paste 0 select 1 --paste
sleep 1
PASTES_AFTER="$(grep -c 'timing ReturnFocusAndPaste' "$SHELL_LOG" 2>/dev/null || true)"
echo "- select 1 --paste: ReturnFocusAndPaste in the extension's log $PASTES_BEFORE → $PASTES_AFTER (key delivery is live, MC)" >>"$RESULTS"
[[ "$PASTES_AFTER" -gt "$PASTES_BEFORE" ]] || fail "select --paste did not reach ReturnFocusAndPaste"

cli select_large 4 select "$LARGE_N"
fi

# --- the exit codes ----------------------------------------------------------------------------
cli get_beyond 3 get $((COUNT + 1))
cli get_zero 3 get 0
cli delete_beyond 3 delete $((COUNT + 1))
cli bad_flag 1 get --bogus
cli clear_needs_yes 6 clear
[[ "$("$READ_HIST_BIN" count "$STORE")" == "$COUNT" ]] || fail "a refused clear changed the history"

cli delete_one 0 delete "$FILE_N"
wait_for_count "$STORE" "$((COUNT - 1))" || true
[[ "$("$READ_HIST_BIN" count "$STORE")" == "$((COUNT - 1))" ]] || fail "delete did not drop the item"
COUNT=$((COUNT - 1))

# What reaches the clipboard goes away: select answers 4.
if [[ -n "$ON_KDE" ]]; then
    stop_app "$APP_PID"
    APP_PID="$(APP_READY_LINE="kde capture: lost" COPPY_TEST_NO_DATA_CONTROL=1 start_app "$DATA" "$TMP_DIR/app.log")"
    cli select_no_clipboard 4 select 1
else
gdbus call --session --dest org.gnome.Shell.Extensions --object-path /org/gnome/Shell/Extensions \
    --method org.gnome.Shell.Extensions.DisableExtension "coppy@smlblr.github.io" >/dev/null
for _ in $(seq 1 100); do
    grep -Fq "bridge state: Missing" "$TMP_DIR/app.log" && break
    sleep 0.1
done
grep -Fq "bridge state: Missing" "$TMP_DIR/app.log" || fail "the app never noticed the extension going away"
cli select_no_bridge 4 select 1
gdbus call --session --dest org.gnome.Shell.Extensions --object-path /org/gnome/Shell/Extensions \
    --method org.gnome.Shell.Extensions.EnableExtension "coppy@smlblr.github.io" >/dev/null
fi

cli clear_all 0 clear --all --yes
[[ "$("$READ_HIST_BIN" count "$STORE")" == 0 ]] || fail "clear --all --yes left items"

# No app running: the CLI starts it (0), or cannot (2).
stop_app "$APP_PID"
APP_PID=""
DATA2="$TMP_DIR/data2"
mkdir -p "$DATA2"
# headless-shell.sh shadows an installed package's service file with one that fails (DR-53), and a service
# file that fails is reported (exit 5), never spawned around. With a package installed the bus starts the
# app under test; without one there is no file, and the CLI spawns the executable itself (development build).
SHADOW="$XDG_DATA_HOME/dbus-1/services/io.github.smlblr.Coppy.service"
if [[ -e /usr/share/dbus-1/services/io.github.smlblr.Coppy.service ]]; then
    printf '[D-BUS Service]\nName=io.github.smlblr.Coppy\nExec=%s\n' "$APP_BIN" >"$SHADOW"
else
    rm -f "$SHADOW"
fi
cli toggle_starts_app 0 toggle
# The app the CLI started: its pid from this session's bus (never a name-based kill: the user's own Coppy).
SPAWNED="$(gdbus call --session --dest org.freedesktop.DBus --object-path /org/freedesktop/DBus \
    --method org.freedesktop.DBus.GetConnectionUnixProcessID io.github.smlblr.Coppy | grep -o '[0-9]\{3,\}')"
[[ -n "$SPAWNED" ]] || fail "toggle did not start an app"
kill -TERM "$SPAWNED"
for _ in $(seq 1 60); do kill -0 "$SPAWNED" 2>/dev/null || break; sleep 0.1; done
# Exit 2 here: the session bus cannot be reached, so the app can be neither found nor started
# (client.rs); an app that starts with an unwritable store still starts, which is not a failure.
DBUS_SESSION_BUS_ADDRESS="unix:path=$TMP_DIR/no-such-bus" cli toggle_no_bus 2 toggle

echo >>"$RESULTS"
echo "Exit codes seen:$(printf '%s\n' $CODES_SEEN | sort -un | tr '\n' ' ')— 5 is not produced here: no deterministic trigger exists; every D-Bus error that is not a named one maps to 5 and is asserted by \`cargo test -p coppy-cli --features test-app\` (\`every_exit_code_comes_from_the_documented_error_name\`)." >>"$RESULTS"
for code in 0 1 2 3 4 6; do
    [[ " $CODES_SEEN " == *" $code "* ]] || fail "exit code $code never appeared"
done
echo "  CLI passed: $RESULTS"
