#!/usr/bin/env bash
# The KDE capture check (TASK-5.1.4): in headless KWin of a target, data-control capture records text and
# a ~1 MB PNG byte-identically, skips a 12 MiB type as over cap with the rest kept, logs no content, title
# or 64-hex hash, names the bound global, carries the active window's app id, obeys both ignored-app rules,
# survives an endless type and a 33-type offer, and its thread idles at 0 ticks over 10 s.
#   COPPY_TARGET=debian-13|ubuntu-26.04 COPPY_DESKTOP=kde scripts/check-capture-kde.sh
set -euo pipefail
if [[ "${1:-}" != --inner ]]; then
    [[ "${COPPY_DESKTOP:-gnome}" == kde ]] || { echo "KDE only: check-capture-kde.sh — run with COPPY_DESKTOP=kde COPPY_TARGET=<t>"; exit 0; }
    source "$(dirname "$(realpath "${BASH_SOURCE[0]}")")/target-exec.sh"
    [[ -n "${COPPY_TARGET:-}" ]] || { echo "check-capture-kde.sh: needs COPPY_TARGET=debian-13|ubuntu-26.04: this machine has no KWin" >&2; exit 2; }
    coppy_reexec_in_target "$(realpath "$0")" "$@"

    REPO_ROOT="$(cd "$(dirname "$0")/.." && pwd)"
    TARGET_DIR="$("$REPO_ROOT/scripts/target-dir.sh")"
    (
        cd "$REPO_ROOT"
        cargo build -p coppy --bin coppy
        cargo build -p coppy-core --example read_history
        cargo build --manifest-path tests/support/kde-source/Cargo.toml --target-dir "$TARGET_DIR"
        cargo build --manifest-path tests/support/kde-window/Cargo.toml --target-dir "$TARGET_DIR"
    )
    case "$COPPY_TARGET" in
        debian-13) global=zwlr_data_control_manager_v1 ;;
        *) global=ext_data_control_manager_v1 ;;
    esac
    exec "$REPO_ROOT/scripts/headless-kwin.sh" --target "$COPPY_TARGET" -- \
        env CHECK_TARGET_DIR="$TARGET_DIR" CHECK_GLOBAL="$global" CHECK_SCRIPT="$REPO_ROOT/packaging/kwin/coppy.js" bash "$(realpath "$0")" --inner
fi

BIN="$CHECK_TARGET_DIR/debug"
APP_BIN="$BIN/coppy"
READ_HIST="$BIN/examples/read_history"
SOURCE="$BIN/kde-source"
GSETTINGS_SCHEMA_DIR="$(dirname "$(find -L "$CHECK_TARGET_DIR" -path '*coppy-*/out/schemas/gschemas.compiled' | head -1)")"
export GSETTINGS_SCHEMA_DIR
# A file both gsettings and the app read: the 26.04 image has no dconf.
export GSETTINGS_BACKEND=keyfile
TMP="$(mktemp -d -t coppy-capture-kde.XXXXXX)"
STORE="$TMP/data/coppy"
LOG="$TMP/app.log"
APP_PID=""
SOURCES=()
WINDOWS=()
cleanup() {
    kill ${APP_PID:+"$APP_PID"} ${WINDOWS[@]+"${WINDOWS[@]}"} 2>/dev/null
    rm -rf "$TMP"
}
trap cleanup EXIT
fail() {
    echo "Failed: $1" >&2
    tail -n 30 "$LOG" >&2
    exit 1
}
stored_mime() {
    "$READ_HIST" types "$STORE" | awk -F'\t' -v id="$1" '$1 == id {print $5}' | tr ',' '\n' | grep -m1 "$2"
}

wait_log() {
    for _ in $(seq 1 200); do
        grep -Fq -- "$1" "$LOG" && return 0
        sleep 0.05
    done
    fail "$2"
}
# Debug and the timing lines too, so the leak checks below also read what only debug logs.
start_app() {
    XDG_DATA_HOME="$TMP/data" RUST_LOG="info,coppy=debug,coppy_core=debug,coppy_desktop=debug" COPPY_DEBUG_TIMING=1 \
        COPPY_KWIN_SCRIPT="$CHECK_SCRIPT" "$APP_BIN" >"$LOG" 2>&1 &
    APP_PID=$!
    wait_log 'capture attached' "the app never attached capture"
    wait_log "app_id=\"$1\"" "$1 was never reported as the active window"
}
open_window() {
    "$BIN/kde-window" "$1" >/dev/null 2>&1 &
    WINDOWS+=($!)
}
open_window org.example.Listed
start_app org.example.Listed
grep -Fq "kde capture: bound $CHECK_GLOBAL" "$LOG" || fail "the log does not name $CHECK_GLOBAL"
echo "1. bound $CHECK_GLOBAL; capture attached"

TEXT="Coppy KDE check ✓ $RANDOM$RANDOM"
printf '%s' "$TEXT" >"$TMP/text.txt"
"$SOURCE" --type "text/plain;charset=utf-8=$TMP/text.txt" --hold-ms 5000 >/dev/null 2>&1 &
SOURCES+=($!)
"$READ_HIST" wait_for_count "$STORE" 1 5 >/dev/null || fail "the text was not recorded"
[[ "$("$READ_HIST" read "$STORE" 1 "$(stored_mime 1 text)")" == "$TEXT" ]] || fail "the text is not byte-identical"
echo "2. text recorded byte-identically"

python3 -I - "$TMP/image.png" <<'PY'
import os, struct, sys, zlib
w, h = 600, 560
raw = b"".join(b"\x00" + os.urandom(w * 3) for _ in range(h))
def chunk(kind, data):
    return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data) & 0xFFFFFFFF)
png = b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", w, h, 8, 2, 0, 0, 0))
png += chunk(b"IDAT", zlib.compress(raw, 1)) + chunk(b"IEND", b"")
open(sys.argv[1], "wb").write(png)
PY
"$SOURCE" --type "image/png=$TMP/image.png" --hold-ms 5000 >/dev/null 2>&1 &
SOURCES+=($!)
"$READ_HIST" wait_for_count "$STORE" 2 10 >/dev/null || fail "the PNG was not recorded"
"$READ_HIST" read "$STORE" 2 "$(stored_mime 2 png)" >"$TMP/image.out"
cmp -s "$TMP/image.png" "$TMP/image.out" || fail "the PNG is not byte-identical"
echo "3. a $(stat -c %s "$TMP/image.png")-byte PNG recorded byte-identically"

head -c $((12 * 1024 * 1024)) /dev/urandom >"$TMP/big.bin"
printf 'kept beside the big one %s' "$RANDOM" >"$TMP/small.txt"
"$SOURCE" --type "image/png=$TMP/big.bin" --type "text/plain;charset=utf-8=$TMP/small.txt" --hold-ms 8000 >/dev/null 2>&1 &
SOURCES+=($!)
"$READ_HIST" wait_for_count "$STORE" 3 15 >/dev/null || fail "the copy with a 12 MiB type was not recorded"
types3="$("$READ_HIST" types "$STORE" | awk -F'\t' '$1 == 3 {print $5}')"
grep -qi png <<<"$types3" && fail "the 12 MiB type was stored ($types3)"
grep -qi text <<<"$types3" || fail "the small type beside the 12 MiB one was not kept ($types3)"
grep -Fq 'mime_type="image/png" cause="over cap"' "$LOG" || fail "the 12 MiB type was skipped, but not as over cap"
echo "4. the 12 MiB type skipped as over cap, the text kept ($types3)"

grep -Fq "$TEXT" "$LOG" && fail "the text leaked into the log"
grep -Fq "kept beside the big one" "$LOG" && fail "a copied text leaked into the log"
grep -Eq '\b[0-9a-f]{64}\b' "$LOG" && fail "a 64-hex hash is in the log"
echo "5. the log carries no content, title or hash"
apps() { sqlite3 "file:$STORE/history.sqlite3?mode=ro" "select distinct coalesce(application, '') from items"; }
[[ "$(apps)" == org.example.Listed ]] || fail "the items' source apps are '$(apps)', not the active window's"
echo "5b. every copy names the active window's app"

# An endless type must cost the cap and no more; the type beside it is kept.
"$SOURCE" --type "image/png=endless" --type "text/plain;charset=utf-8=$TMP/text.txt" --type "text/html=$TMP/small.txt" --hold-ms 8000 >/dev/null 2>&1 &
SOURCES+=($!)
for _ in $(seq 1 200); do
    [[ "$(grep -Fc 'mime_type="image/png" cause="over cap"' "$LOG")" -ge 2 ]] && break
    sleep 0.05
done
[[ "$(grep -Fc 'mime_type="image/png" cause="over cap"' "$LOG")" -ge 2 ]] || fail "an endless type was not stopped at the cap"
many=()
for i in $(seq 1 33); do many+=(--type "text/x-$i=$TMP/small.txt"); done
"$SOURCE" "${many[@]}" --hold-ms 3000 >/dev/null 2>&1 &
SOURCES+=($!)
wait_log 'field="mime_types"' "a 33-type offer was not refused"
echo "5c. an endless type stops at the cap; a 33-type offer is refused whole"

# The rules are read at start, so each case is a start (security review F7). copy <text>: one copy.
copy() {
    printf '%s' "$1" >"$TMP/rule.txt"
    "$SOURCE" --type "text/plain;charset=utf-8=$TMP/rule.txt" --hold-ms 4000 >/dev/null 2>&1 &
    SOURCES+=($!)
}
titles() { sqlite3 "file:$STORE/history.sqlite3?mode=ro" "select title from items"; }
restart() {
    kill -TERM "$APP_PID"
    wait "$APP_PID" 2>/dev/null || true
    start_app "$1"
}
stored() {
    for _ in $(seq 1 100); do titles | grep -Fxq "$1" && return 0; sleep 0.05; done
    fail "'$1' was not stored"
}
skipped() {
    wait_log 'reason=IgnoredApp' "'$1' was not skipped as an ignored app's copy"
    titles | grep -Fxq "$1" && fail "'$1' was stored"
    return 0
}
gsettings set io.github.smlblr.Coppy ignored-apps "['org.example.Listed']"
restart org.example.Listed
copy "listed, ignored"
skipped "listed, ignored"
gsettings set io.github.smlblr.Coppy ignore-all-apps-except-listed true
restart org.example.Listed
copy "listed, the only one kept"
stored "listed, the only one kept"
open_window org.example.Other
wait_log 'app_id="org.example.Other"' "the second window was not reported"
copy "other, not listed"
skipped "other, not listed"
gsettings set io.github.smlblr.Coppy ignore-all-apps-except-listed false
restart org.example.Other
copy "other, kept"
stored "other, kept"
echo "5d. both ignored-app rules match on the source app"

# What the clipboard held before the start has no known source, so no rule could have judged it (C-112).
kill -TERM "$APP_PID"
wait "$APP_PID" 2>/dev/null || true
printf 'there before the start' >"$TMP/before.txt"
"$SOURCE" --type "text/plain;charset=utf-8=$TMP/before.txt" --hold-ms 20000 >/dev/null 2>&1 &
SOURCES+=($!)
sleep 1
start_app org.example.Other
copy "after the start"
stored "after the start"
titles | grep -Fxq "there before the start" && fail "the clipboard's content from before the start was recorded"
echo "5e. the clipboard's content from before the start is not recorded"

open_window "org.example.Müsik"
wait_log 'field="app_id"' "the window with an unusable id was not refused"
copy "from an unidentified window"
wait_log "a copy from an unidentified window is dropped" "the copy was credited to another app"
titles | grep -Fxq "from an unidentified window" && fail "a copy from an unidentified window was stored"
echo "5f. a copy from a window with an unusable id is dropped"

TID=""
for comm in /proc/"$APP_PID"/task/*/comm; do
    if grep -Fq 'coppy-kde-capt' "$comm" 2>/dev/null; then
        TID="$(basename "$(dirname "$comm")")"
    fi
done
[[ -n "$TID" ]] || fail "no coppy-kde-capture thread"
# Context switches, not CPU ticks: a timer costing microseconds per wake still reads 0 ticks.
wakes() { awk '/ctxt_switches/ {s += $2} END {print s}' "/proc/$APP_PID/task/$TID/status"; }
# A source that ends clears the selection, which is an event: end them all before measuring.
kill "${SOURCES[@]}" 2>/dev/null || true
sleep 2
before="$(wakes)"
sleep 10
after="$(wakes)"
[[ -n "$before" && "$after" -eq "$before" ]] || fail "the capture thread woke $((after - before)) times while idle"
echo "6. the capture thread did not wake once over 10 s"
echo "check-capture-kde: all passed on $CHECK_GLOBAL"
