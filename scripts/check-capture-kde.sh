#!/usr/bin/env bash
# The KDE capture check (TASK-5.1.4): in headless KWin of a target, data-control capture records text and
# a ~1 MB PNG byte-identically, skips a 12 MiB type as over cap with the rest kept, logs no content, title
# or 64-hex hash, names the bound global, and its thread idles at 0 ticks over 10 s.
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
    )
    case "$COPPY_TARGET" in
        debian-13) global=zwlr_data_control_manager_v1 ;;
        *) global=ext_data_control_manager_v1 ;;
    esac
    exec "$REPO_ROOT/scripts/headless-kwin.sh" --target "$COPPY_TARGET" -- \
        env CHECK_TARGET_DIR="$TARGET_DIR" CHECK_GLOBAL="$global" bash "$(realpath "$0")" --inner
fi

BIN="$CHECK_TARGET_DIR/debug"
APP_BIN="$BIN/coppy"
READ_HIST="$BIN/examples/read_history"
SOURCE="$BIN/kde-source"
GSETTINGS_SCHEMA_DIR="$(dirname "$(find -L "$CHECK_TARGET_DIR" -path '*coppy-*/out/schemas/gschemas.compiled' | head -1)")"
export GSETTINGS_SCHEMA_DIR
TMP="$(mktemp -d -t coppy-capture-kde.XXXXXX)"
STORE="$TMP/data/coppy"
LOG="$TMP/app.log"
APP_PID=""
SOURCES=()
cleanup() {
    [[ -n "$APP_PID" ]] && kill -TERM "$APP_PID" 2>/dev/null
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

# Debug and the timing lines too, so the leak checks below also read what only debug logs.
XDG_DATA_HOME="$TMP/data" RUST_LOG="info,coppy=debug,coppy_core=debug,coppy_desktop=debug" COPPY_DEBUG_TIMING=1 \
    "$APP_BIN" >"$LOG" 2>&1 &
APP_PID=$!
for _ in $(seq 1 200); do
    grep -Fq 'capture attached' "$LOG" && break
    sleep 0.05
done
grep -Fq 'capture attached' "$LOG" || fail "the app never attached capture"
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
with_app="$(sqlite3 "file:$STORE/history.sqlite3?mode=ro" "select count(*) from items where coalesce(application, '') != ''")"
[[ "$with_app" -eq 0 ]] || fail "$with_app item(s) carry an application; KDE has no source app before Phase-5.2"
echo "5b. no stored item names an application (§15 item 15, Phase-5.2 fills it)"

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
