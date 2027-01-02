#!/usr/bin/env bash
# The popup's strings in the process language (TASK-3.4.1, criterion 8): once in English with no
# catalogue on the path, once in German with the built catalogues. gettext ignores LANGUAGE under a
# C locale without a word, so both runs use a generated UTF-8 locale.
set -euo pipefail
source "$(dirname "$(realpath "${BASH_SOURCE[0]}")")/target-exec.sh"; coppy_desktop_gate gnome-only "reads the popup's strings in headless GNOME Shell"

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
cd "$REPO_ROOT"
LOCALE_DIR="$("$SCRIPT_DIR/i18n/build.sh" | tail -n 1)"
TARGET_DIR="$("$SCRIPT_DIR/target-dir.sh")"
export CARGO_TARGET_DIR="$TARGET_DIR"
TEST_BIN="$(cargo test ${COPPY_APP_FEATURES:-} -p coppy --bin coppy --no-run --message-format=json | jq -r 'select(.profile.test == true) | .executable' | grep -v '^null$' | tail -n 1)"
[[ -x "$TEST_BIN" ]] || { echo "check-translations: no test binary" >&2; exit 1; }
SCHEMA_DIR="$(dirname "$(find -L "$TARGET_DIR" -path '*coppy-*/out/schemas/gschemas.compiled' | head -1)")"

INNER="$(mktemp -t check-translations-inner.XXXXXX.sh)"
trap 'rm -f "$INNER"' EXIT
cat >"$INNER" <<'INNER_EOF'
#!/usr/bin/env bash
set -euo pipefail
export GSETTINGS_SCHEMA_DIR="$2"
gdbus call --session --dest io.github.smlblr.CoppyTestSource --object-path /io/github/smlblr/CoppyTestSource \
    --method io.github.smlblr.CoppyTestSource1.WarpPointer 1 1 >/dev/null
shift 2
"$@" --ignored popup_translations_labels --test-threads=1 --nocapture
INNER_EOF
chmod +x "$INNER"

run() { # description, env assignments...
    local what="$1"
    shift
    echo "=== $what ==="
    local log
    log="$(mktemp -t check-translations-log.XXXXXX)"
    "$SCRIPT_DIR/headless-shell.sh" --extension coppy-test-source@smlblr.github.io -- \
        "$INNER" _ "$SCHEMA_DIR" env LANG=en_US.UTF-8 LC_ALL=en_US.UTF-8 "$@" "$TEST_BIN" | tee "$log"
    # A renamed test runs zero tests and exits 0.
    grep -q '1 passed' "$log" || { echo "check-translations: the labels test did not run" >&2; rm -f "$log"; exit 1; }
    rm -f "$log"
}
run "English: LANGUAGE=de but no catalogue on the path" LANGUAGE=de
run "German: LANGUAGE=de with the built catalogues" LANGUAGE=de COPPY_LOCALEDIR="$LOCALE_DIR"
echo "=== check-translations: ok ==="
