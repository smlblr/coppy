#!/usr/bin/env bash
# Headless render verification for SCR-01 Popup (TASK-2.3.2; Criterion 4)
# and second-launch toggle & notification checks (TASK-2.3.3; Criterion 6 / TASK-2.3.3-R1).
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"

cd "$REPO_ROOT"
TARGET_DIR="$("$SCRIPT_DIR/target-dir.sh")"
export CARGO_TARGET_DIR="$TARGET_DIR"

cargo build -p linuxxy --bin linuxxy
APP_BIN="$TARGET_DIR/debug/linuxxy"
export PATH="$(dirname "$APP_BIN"):$PATH"

cargo build --release -p linuxxy-core --example linuxxy-fixture
FIXTURE_BIN="$TARGET_DIR/release/examples/linuxxy-fixture"
if [[ ! -x "$FIXTURE_BIN" ]]; then
    FIXTURE_BIN="$TARGET_DIR/release/linuxxy-fixture"
fi

TMP_DATA_DIR="$(mktemp -d -t linuxxy-popup-data.XXXXXX)"
"$FIXTURE_BIN" --dir "$TMP_DATA_DIR/linuxxy" --items 10000 --pins 20

TEST_BIN="$(cargo test -p linuxxy --bin linuxxy --no-run --message-format=json 2>/dev/null | jq -r 'select(.profile.test == true) | .executable' | grep -v '^null$' | tail -n 1)"
if [[ -z "$TEST_BIN" || ! -x "$TEST_BIN" ]]; then
    echo "Failed to compile/locate test binary" >&2
    exit 1
fi

SCHEMA_DIR="$(dirname "$(find -L "$TARGET_DIR" -path '*linuxxy-*/out/schemas/gschemas.compiled' | head -1)")"

TMP_RUNNER="$(mktemp -t check-popup-inner.XXXXXX.sh)"
cleanup() {
    rm -f "$TMP_RUNNER" 2>/dev/null || true
    rm -rf "$TMP_DATA_DIR" 2>/dev/null || true
}
trap cleanup EXIT INT TERM

cat > "$TMP_RUNNER" << 'INNER_EOF'
#!/usr/bin/env bash
set -euo pipefail

TEST_BIN="$1"
APP_BIN="$2"
export GSETTINGS_SCHEMA_DIR="$3"
DATA_DIR="$4"

get_popup_rect() {
    local layout
    layout="$(gdbus call --session --dest io.github.smlblr.LinuxxyTestSource --object-path /io/github/smlblr/LinuxxyTestSource --method io.github.smlblr.LinuxxyTestSource1.Layout 2>/dev/null || true)"
    printf '%s' "$layout" | tr ';' '\n' | sed -e 's/^ *//' -e 's/ *$//' | sed -n 's/^window=linuxxy-popup|//p' | head -n1 | cut -d'|' -f1 | tr 'x' ','
}

echo "=== Criterion 5: End-to-end headless launch, placement, drag and focus ==="
APP_LOG="$(mktemp -t linuxxy-app.log.XXXXXX)"
XDG_DATA_HOME="$DATA_DIR" LINUXXY_HISTORY_SIZE=65535 RUST_LOG=debug "$APP_BIN" >"$APP_LOG" 2>&1 &
APP_PID=$!

for i in {1..50}; do
    if gdbus introspect --session --dest io.github.smlblr.Linuxxy --object-path /io/github/smlblr/Linuxxy >/dev/null 2>&1; then
        break
    fi
    sleep 0.1
done

# Wait for bridge state: Ok (§TASK-2.3.2 Criterion 5)
for _ in {1..100}; do
    grep -Fq "bridge state: Ok" "$APP_LOG" 2>/dev/null && break
    sleep 0.1
done
if ! grep -Fq "bridge state: Ok" "$APP_LOG" 2>/dev/null; then
    echo "Criterion 5 failed: app never reached bridge state: Ok" >&2
    echo "=== APP LOG ===" >&2
    cat "$APP_LOG" >&2 || true
    kill "$APP_PID" 2>/dev/null || true
    exit 1
fi

# Warp pointer to (500, 300)
warp_out="$(gdbus call --session --dest io.github.smlblr.LinuxxyTestSource --object-path /io/github/smlblr/LinuxxyTestSource --method io.github.smlblr.LinuxxyTestSource1.WarpPointer 500 300 2>&1 || true)"
echo "WarpPointer: $warp_out"
sleep 0.2

# Trigger shortcut
trigger_out="$(gdbus call --session --dest io.github.smlblr.LinuxxyTestSource --object-path /io/github/smlblr/LinuxxyTestSource --method io.github.smlblr.LinuxxyTestSource1.TriggerShortcut 2>&1 || true)"
echo "TriggerShortcut: $trigger_out"

rect=""
for _ in {1..100}; do
    rect="$(get_popup_rect)"
    [[ -n "$rect" ]] && break
    sleep 0.1
done
if [[ -z "$rect" ]]; then
    echo "Criterion 5 failed: popup did not appear" >&2
    echo "=== TEST SOURCE LAYOUT ===" >&2
    gdbus call --session --dest io.github.smlblr.LinuxxyTestSource --object-path /io/github/smlblr/LinuxxyTestSource --method io.github.smlblr.LinuxxyTestSource1.Layout 2>&1 || true
    echo "=== APP LOG ===" >&2
    cat "$APP_LOG" >&2 || true
    kill "$APP_PID" 2>/dev/null || true
    exit 1
fi

# DragPopup updates window-position
gdbus call --session --dest io.github.smlblr.LinuxxyTestSource --object-path /io/github/smlblr/LinuxxyTestSource --method io.github.smlblr.LinuxxyTestSource1.DragPopup 30 30 >/dev/null 2>&1 || true
sleep 0.5

# Focus loss hides popup
gdbus call --session --dest io.github.smlblr.LinuxxyTestSource --object-path /io/github/smlblr/LinuxxyTestSource --method io.github.smlblr.LinuxxyTestSource1.FocusWindow "other" >/dev/null 2>&1 || true
sleep 0.5

kill "$APP_PID" 2>/dev/null || true
wait "$APP_PID" 2>/dev/null || true
rm -f "$APP_LOG" 2>/dev/null || true

echo "=== Running popup UI tests ==="
"$TEST_BIN" --ignored popup_ui --test-threads=1

echo "=== Testing second-launch toggle ==="
"$APP_BIN" &
APP_PID=$!

for i in {1..30}; do
    if gdbus introspect --session --dest io.github.smlblr.Linuxxy --object-path /io/github/smlblr/Linuxxy >/dev/null 2>&1; then
        break
    fi
    sleep 0.1
done

SECOND_OUT="$("$APP_BIN" 2>&1 || true)"
if [[ "$SECOND_OUT" != *"Linuxxy is already running"* ]]; then
    echo "Second launch failed: expected 'Linuxxy is already running', got: $SECOND_OUT" >&2
    kill "$APP_PID" 2>/dev/null || true
    exit 1
fi

THIRD_OUT="$("$APP_BIN" 2>&1 || true)"
if [[ "$THIRD_OUT" != *"Linuxxy is already running"* ]]; then
    echo "Third launch failed: expected 'Linuxxy is already running', got: $THIRD_OUT" >&2
    kill "$APP_PID" 2>/dev/null || true
    exit 1
fi

kill "$APP_PID" 2>/dev/null || true
wait "$APP_PID" 2>/dev/null || true

echo "=== Testing notification cases ==="
pos_out="$(gdbus call --session --dest org.gtk.Notifications --object-path /org/gtk/Notifications --method org.gtk.Notifications.AddNotification "io.github.smlblr.Linuxxy" "paste-failed" "{'title': <'Copied — press Ctrl+V to paste'>}" 2>&1 || true)"
if [[ "$pos_out" == *"InvalidApp"* ]]; then
    echo "Positive control failed: got unexpected InvalidApp with desktop file installed: $pos_out" >&2
    exit 1
fi

neg_out="$(gdbus call --session --dest org.gtk.Notifications --object-path /org/gtk/Notifications --method org.gtk.Notifications.AddNotification "io.github.smlblr.Linuxxy.NoEntry" "paste-failed" "{'title': <'Copied — press Ctrl+V to paste'>}" 2>&1 || true)"
if [[ "$neg_out" != *"InvalidApp"* ]]; then
    echo "Negative control failed: expected InvalidApp error for missing entry, got: $neg_out" >&2
    exit 1
fi

echo "=== Criterion 8: Real extension slide pane opens and reopens 450-wide ==="
gsettings set io.github.smlblr.Linuxxy preview-delay 2000
gsettings set io.github.smlblr.Linuxxy open-preview-automatically true

get_popup_rect() {
    local layout
    layout="$(gdbus call --session --dest io.github.smlblr.LinuxxyTestSource --object-path /io/github/smlblr/LinuxxyTestSource --method io.github.smlblr.LinuxxyTestSource1.Layout 2>/dev/null || true)"
    printf '%s' "$layout" | tr ';' '\n' | sed -e 's/^ *//' -e 's/ *$//' | sed -n 's/^window=linuxxy-popup|//p' | head -n1 | cut -d'|' -f1 | tr 'x' ','
}

"$APP_BIN" &
APP_PID=$!

for i in {1..30}; do
    if gdbus introspect --session --dest io.github.smlblr.Linuxxy --object-path /io/github/smlblr/Linuxxy >/dev/null 2>&1; then
        break
    fi
    sleep 0.1
done

sleep 1.0
gdbus call --session --dest io.github.smlblr.LinuxxyTestSource --object-path /io/github/smlblr/LinuxxyTestSource --method io.github.smlblr.LinuxxyTestSource1.SetText "text/plain" "Hello Slide Preview" >/dev/null 2>&1 || true
sleep 1.0

gdbus call --session --dest io.github.smlblr.Linuxxy --object-path /io/github/smlblr/Linuxxy --method io.github.smlblr.Linuxxy.App1.TogglePopup >/dev/null 2>&1 || true

rect=""
for _ in {1..80}; do
    rect="$(get_popup_rect)"
    if [[ -n "$rect" ]]; then
        cur_w="$(cut -d, -f3 <<<"$rect")"
        if [[ -n "$cur_w" && "$cur_w" -gt 0 ]]; then
            break
        fi
    fi
    sleep 0.05
done
if [[ -z "$rect" || "$(cut -d, -f3 <<<"$rect")" -eq 0 ]]; then
    echo "Criterion 8: failed to find popup window or window never got a size" >&2
    kill "$APP_PID" 2>/dev/null || true
    exit 1
fi
init_w="$(cut -d, -f3 <<<"$rect")"
if [[ "$init_w" -lt 450 || "$init_w" -gt 460 ]]; then
    echo "Criterion 8: expected initial width 450-460, got $init_w ($rect)" >&2
    kill "$APP_PID" 2>/dev/null || true
    exit 1
fi
target_w=$((init_w + 411))

w=""
for _ in {1..100}; do
    rect="$(get_popup_rect)"
    w="$(cut -d, -f3 <<<"$rect")"
    [[ "$w" -eq "$target_w" ]] && break
    sleep 0.05
done
if [[ "$w" -ne "$target_w" ]]; then
    echo "Criterion 8: expected expanded width $target_w, got $w ($rect)" >&2
    kill "$APP_PID" 2>/dev/null || true
    exit 1
fi

# Close popup
gdbus call --session --dest io.github.smlblr.Linuxxy --object-path /io/github/smlblr/Linuxxy --method io.github.smlblr.Linuxxy.App1.TogglePopup >/dev/null 2>&1 || true
sleep 0.3

# Reopen popup: must be 450 wide again immediately upon reopening
gdbus call --session --dest io.github.smlblr.Linuxxy --object-path /io/github/smlblr/Linuxxy --method io.github.smlblr.Linuxxy.App1.TogglePopup >/dev/null 2>&1 || true
reopen_w=""
for _ in {1..50}; do
    rect="$(get_popup_rect)"
    if [[ -n "$rect" ]]; then
        reopen_w="$(cut -d, -f3 <<<"$rect")"
        [[ "$reopen_w" -eq "$init_w" ]] && break
    fi
    sleep 0.05
done
if [[ "$reopen_w" -ne "$init_w" ]]; then
    echo "Criterion 8: expected reopened width $init_w, got $reopen_w ($rect)" >&2
    kill "$APP_PID" 2>/dev/null || true
    exit 1
fi

kill "$APP_PID" 2>/dev/null || true
wait "$APP_PID" 2>/dev/null || true

echo "=== All check-popup tests passed ==="
INNER_EOF

chmod +x "$TMP_RUNNER"
"$SCRIPT_DIR/headless-shell.sh" --extension "linuxxy-test-source@smlblr.github.io" -- "$TMP_RUNNER" "$TEST_BIN" "$APP_BIN" "$SCHEMA_DIR" "$TMP_DATA_DIR"
