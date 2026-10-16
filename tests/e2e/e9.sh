#!/usr/bin/env bash
# E2E Flow E9: kill -9 mid-burst, crash recovery, WAL integrity, blob persistence.
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
source "$SCRIPT_DIR/lib.sh"

echo "=== Running E2E Flow E9 (kill -9 mid-burst and crash resilience) ==="
TMP_DIR="$(mktemp -d -t linuxxy-e9.XXXXXX)"
trap 'rm -rf "$TMP_DIR"' EXIT

DATA_DIR="$TMP_DIR/e9_data"
LOG_FILE="$TMP_DIR/e9_app.log"
STORE_DIR="$DATA_DIR/linuxxy"
IMG_DIR="$TMP_DIR/images"
mkdir -p "$IMG_DIR"

echo "  Generating 20 distinct ~512 KiB PNG fixtures for blob storage..."
python3 -c "
import struct, zlib, os
width, height = 512, 350
for idx in range(20):
    raw = os.urandom((width * 3 + 1) * height)
    compressed = zlib.compress(raw, level=1)
    png = b'\x89PNG\r\n\x1a\n'
    ihdr = struct.pack('>IIBBBBB', width, height, 8, 2, 0, 0, 0)
    png += struct.pack('>I', len(ihdr)) + b'IHDR' + ihdr + struct.pack('>I', zlib.crc32(b'IHDR' + ihdr))
    png += struct.pack('>I', len(compressed)) + b'IDAT' + compressed + struct.pack('>I', zlib.crc32(b'IDAT' + compressed))
    png += struct.pack('>I', 0) + b'IEND' + struct.pack('>I', zlib.crc32(b'IEND'))
    with open(f'$IMG_DIR/img_{idx}.png', 'wb') as f:
        f.write(png)
"

APP_PID="$(start_app "$DATA_DIR" "$LOG_FILE")"
echo "  App started with PID $APP_PID"

echo "  Starting background burst of 200 copies (unpaced)..."
(
    set +e
    img_idx=0
    for j in $(seq 1 200); do
        if (( j % 10 == 0 )) && (( img_idx < 20 )); then
            set_clipboard_file "image/png" "$IMG_DIR/img_${img_idx}.png"
            img_idx=$((img_idx + 1))
        else
            set_clipboard_text "text/plain" "Burst copy #$j: $j-$(date +%s%N)"
        fi
        sleep 0.02
    done
) &
BURST_PID=$!

echo "  Waiting for store row count to reach between 50 and 200 before killing app..."
KILL_TRIGGERED=0
SNAPSHOT_IDS=""
ROW_COUNT_AT_KILL=0

for _ in $(seq 1 120); do
    count="$("$READ_HIST_BIN" count "$STORE_DIR" 2>/dev/null || echo 0)"
    if (( count >= 55 )); then
        # Take read-only snapshot of IDs just before kill
        SNAPSHOT_IDS="$(sqlite3 'file:'"$STORE_DIR/history.sqlite3"'?mode=ro' 'select id from items order by id' 2>/dev/null || true)"
        ROW_COUNT_AT_KILL="$(echo "$SNAPSHOT_IDS" | grep -c . || echo 0)"

        if (( ROW_COUNT_AT_KILL >= 50 && ROW_COUNT_AT_KILL < 200 )); then
            echo "  Killing app with PID $APP_PID (rows committed so far: $ROW_COUNT_AT_KILL)..."
            kill -9 "$APP_PID" 2>/dev/null || true
            KILL_TRIGGERED=1
            break
        fi
    fi
    sleep 0.05
done

wait "$BURST_PID" 2>/dev/null || true

if [[ "$KILL_TRIGGERED" -ne 1 ]]; then
    echo "E9 FAILED: Kill was not triggered between 50 and 200 rows! Current count: $ROW_COUNT_AT_KILL" >&2
    stop_app "$APP_PID"
    exit 1
fi

# Ensure app is dead
while kill -0 "$APP_PID" 2>/dev/null; do
    kill -9 "$APP_PID" 2>/dev/null || true
    sleep 0.05
done

# Record WAL size at kill time
WAL_FILE="$STORE_DIR/history.sqlite3-wal"
WAL_SIZE_AT_KILL=0
if [[ -f "$WAL_FILE" ]]; then
    WAL_SIZE_AT_KILL="$(stat -c %s "$WAL_FILE")"
fi
echo "  WAL size at kill time: $WAL_SIZE_AT_KILL bytes"

# Copy database files aside for evidence, and check the copy before the app touches the store.
BACKUP_DIR="$TMP_DIR/killed_store_backup"
mkdir -p "$BACKUP_DIR"
cp -r "$STORE_DIR"/. "$BACKUP_DIR/"
BACKUP_INTEGRITY="$(sqlite3 "$BACKUP_DIR/history.sqlite3" "PRAGMA integrity_check;")"
if [[ "$BACKUP_INTEGRITY" != "ok" ]]; then
    echo "E9 FAILED: integrity_check on the killed store's copy returned '$BACKUP_INTEGRITY'" >&2
    exit 1
fi
BLOB_ROWS_AT_KILL="$(sqlite3 "$BACKUP_DIR/history.sqlite3" "select count(*) from contents where value is null;")"
if [[ "$BLOB_ROWS_AT_KILL" -lt 1 ]]; then
    echo "E9 FAILED: no blob-backed content was committed before the kill — the burst proves nothing about blobs" >&2
    exit 1
fi

# Restart the app on the same XDG_DATA_HOME and wait until its worker has opened the store
# (start-up recovery runs inside History::open, after "bridge state: Ok").
echo "  Restarting app on the same data directory..."
RESTART_LOG="$TMP_DIR/e9_restart.log"
RESTART_PID="$(start_app "$DATA_DIR" "$RESTART_LOG")"
READY=0
for _ in $(seq 1 100); do
    if grep -Fq "capture worker ready" "$RESTART_LOG"; then
        READY=1
        break
    fi
    sleep 0.05
done
if [[ "$READY" -ne 1 ]] || grep -Eq "ERROR|cannot open the history store" "$RESTART_LOG"; then
    echo "E9 FAILED: restarted app did not open the store cleanly" >&2
    cat "$RESTART_LOG" >&2
    stop_app "$RESTART_PID"
    exit 1
fi
echo "  Restarted app opened the store (PID $RESTART_PID)"

# Stop restarted app cleanly
stop_app "$RESTART_PID"

# Run PRAGMA integrity_check
echo "  Verifying database integrity..."
INTEGRITY="$(sqlite3 "$STORE_DIR/history.sqlite3" "PRAGMA integrity_check;")"
if [[ "$INTEGRITY" != "ok" ]]; then
    echo "E9 FAILED: PRAGMA integrity_check returned '$INTEGRITY', expected 'ok'" >&2
    exit 1
fi
echo "  PRAGMA integrity_check: ok"

# Verify all blob files exist and their BLAKE3 hashes match
echo "  Verifying blob files and hashes (at least $BLOB_ROWS_AT_KILL)..."
if ! BLOB_REPORT="$("$READ_HIST_BIN" verify_blobs "$STORE_DIR" "$BLOB_ROWS_AT_KILL")"; then
    echo "E9 FAILED: Blob verification failed!" >&2
    exit 1
fi
echo "  $BLOB_REPORT"

# Verify every ID from snapshot is present after restart
echo "  Verifying all snapshot IDs ($ROW_COUNT_AT_KILL items) are preserved after crash..."
RESTARTED_IDS="$(sqlite3 'file:'"$STORE_DIR/history.sqlite3"'?mode=ro' 'select id from items order by id')"

MISSING_IDS=0
while IFS= read -r id; do
    [[ -z "$id" ]] && continue
    if ! echo "$RESTARTED_IDS" | grep -Fqx "$id"; then
        echo "E9 FAILED: Item ID $id from pre-kill snapshot missing after restart!" >&2
        MISSING_IDS=$((MISSING_IDS + 1))
    fi
done <<< "$SNAPSHOT_IDS"

if [[ "$MISSING_IDS" -gt 0 ]]; then
    echo "E9 FAILED: $MISSING_IDS items lost across crash!" >&2
    exit 1
fi
echo "  All $ROW_COUNT_AT_KILL pre-kill items are present after restart."

# Write evidence artifact
RESULT_FILE="$ARCHIVE_DIR/e9-result.md"
cat <<EOF > "$RESULT_FILE"
# E2E Flow E9 Verification Report

- **Date:** $(date -Iseconds)
- **Flow:** E9 (kill -9 mid-burst, crash recovery, WAL integrity, blob persistence)
- **Status:** PASSED

## Summary
- **Kill Target PID:** $APP_PID (killed via \`kill -9\`)
- **Row Count at Kill:** $ROW_COUNT_AT_KILL (verified within range 50..200)
- **WAL Size at Kill Time:** $WAL_SIZE_AT_KILL bytes
- **Restart Verification:** App restarted on the same \`XDG_DATA_HOME\` and logged \`capture worker ready\` (store opened, start-up recovery ran) with no error line; the killed store's copy also passed \`integrity_check\` before the restart
- **Database Integrity:** \`PRAGMA integrity_check\` returned \`ok\`
- **Blob File Verification:** $BLOB_REPORT (blob-backed rows committed before the kill: $BLOB_ROWS_AT_KILL)
- **Item Retention:** All $ROW_COUNT_AT_KILL items present in the pre-kill snapshot survived restart with zero loss

## Artifacts
- **App Log (Pre-kill):** \`e9-app.log\`
- **App Log (Restart):** \`e9-restart.log\`
- **Shell Log:** \`shell_e9.log\`
EOF
cp "$LOG_FILE" "$ARCHIVE_DIR/e9-app.log"
cp "$RESTART_LOG" "$ARCHIVE_DIR/e9-restart.log"

echo "=== E9 PASSED successfully! Report written to $RESULT_FILE ==="
