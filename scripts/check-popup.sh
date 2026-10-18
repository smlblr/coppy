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

TEST_BIN="$(cargo test -p linuxxy --bin linuxxy --no-run --message-format=json 2>/dev/null | jq -r 'select(.profile.test == true) | .executable' | grep -v '^null$' | tail -n 1)"
if [[ -z "$TEST_BIN" || ! -x "$TEST_BIN" ]]; then
    echo "Failed to compile/locate test binary" >&2
    exit 1
fi

TMP_RUNNER="$(mktemp -t check-popup-inner.XXXXXX.sh)"
cleanup() {
    rm -f "$TMP_RUNNER" 2>/dev/null || true
}
trap cleanup EXIT INT TERM

cat > "$TMP_RUNNER" <<INNER_EOF
#!/usr/bin/env bash
set -euo pipefail

echo "=== Running popup UI tests ==="
"$TEST_BIN" --ignored popup_ui --test-threads=1

echo "=== Testing second-launch toggle ==="
"$APP_BIN" &
APP_PID=\$!

for i in {1..30}; do
    if gdbus introspect --session --dest io.github.smlblr.Linuxxy --object-path /io/github/smlblr/Linuxxy/App1 >/dev/null 2>&1; then
        break
    fi
    sleep 0.1
done

SECOND_OUT="\$("$APP_BIN" 2>&1 || true)"
if [[ "\$SECOND_OUT" != *"Linuxxy is already running"* ]]; then
    echo "Second launch failed: expected 'Linuxxy is already running', got: \$SECOND_OUT" >&2
    kill "\$APP_PID" 2>/dev/null || true
    exit 1
fi

THIRD_OUT="\$("$APP_BIN" 2>&1 || true)"
if [[ "\$THIRD_OUT" != *"Linuxxy is already running"* ]]; then
    echo "Third launch failed: expected 'Linuxxy is already running', got: \$THIRD_OUT" >&2
    kill "\$APP_PID" 2>/dev/null || true
    exit 1
fi

kill "\$APP_PID" 2>/dev/null || true
wait "\$APP_PID" 2>/dev/null || true

echo "=== Testing notification cases ==="
pos_out="\$(gdbus call --session --dest org.gtk.Notifications --object-path /org/gtk/Notifications --method org.gtk.Notifications.AddNotification "io.github.smlblr.Linuxxy" "paste-failed" "{'title': <'Copied — press Ctrl+V to paste'>}" 2>&1 || true)"
if [[ "\$pos_out" == *"InvalidApp"* ]]; then
    echo "Positive control failed: got unexpected InvalidApp with desktop file installed: \$pos_out" >&2
    exit 1
fi

neg_out="\$(gdbus call --session --dest org.gtk.Notifications --object-path /org/gtk/Notifications --method org.gtk.Notifications.AddNotification "io.github.smlblr.Linuxxy.NoEntry" "paste-failed" "{'title': <'Copied — press Ctrl+V to paste'>}" 2>&1 || true)"
if [[ "\$neg_out" != *"InvalidApp"* ]]; then
    echo "Negative control failed: expected InvalidApp error for missing entry, got: \$neg_out" >&2
    exit 1
fi

echo "=== All check-popup tests passed ==="
INNER_EOF

chmod +x "$TMP_RUNNER"
"$SCRIPT_DIR/headless-shell.sh" -- "$TMP_RUNNER"

