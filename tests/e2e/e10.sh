#!/usr/bin/env bash
# E10 (PROJECT-PLAN §17.2, C-038; TASK-3.4.4): the five bridge conditions, each in its own headless
# shell, then the not-installed banner once more in Turkish. run.sh runs this driver outside any
# shell; each case runs tests/e2e/e10-case.sh inside the shell that produces it. A GNOME answer that
# differs from §15 is a C-nnn, never a retry.
set -euo pipefail
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"
ARCHIVE_DIR="${E2E_ARCHIVE_DIR:?run through tests/e2e/run.sh}"
TMP_DIR="$(mktemp -d -t coppy-e10-driver.XXXXXX)"
trap 'rm -rf "$TMP_DIR"' EXIT

RESULTS="$ARCHIVE_DIR/e10-result.md"
printf '# E10 — the bridge conditions — %s\n' "$(date -Iseconds)" >"$RESULTS"
EXT="gnome-extension/coppy@smlblr.github.io"
BRIDGE_NAME="io.github.smlblr.Coppy.GnomeBridge"

if [[ "${COPPY_DESKTOP:-gnome}" == kde ]]; then
    # §15 items 23 (a build without the backend), 24 (no script) and 25 (no .desktop entry), each in its own KWin.
    for case in no-backend no-script no-desktop-file; do
        bin="$COPPY_TEST_BIN"
        [[ "$case" != no-backend ]] || bin="$COPPY_TEST_BIN_NO_KDE"
        code=0
        "$REPO_ROOT/scripts/headless-kwin.sh" --target "$COPPY_TARGET" --log "$ARCHIVE_DIR/kwin_e10_$case.log" -- \
            env E2E_ARCHIVE_DIR="$ARCHIVE_DIR" COPPY_TARGET_DIR="$COPPY_TARGET_DIR" COPPY_TEST_BIN="$bin" COPPY_DESKTOP=kde \
            GSETTINGS_SCHEMA_DIR="$GSETTINGS_SCHEMA_DIR" bash "$SCRIPT_DIR/e10-case.sh" "$case" || code=$?
        [[ "$code" == 0 ]] || { echo "E10 case $case exited $code" >&2; exit "$code"; }
        echo "  E10 $case passed"
    done
    echo "  E10 passed: $RESULTS"
    exit 0
fi

run_case() { # case, headless-shell options…
    local case="$1"
    shift
    local code=0
    COPPY_DEBUG_TIMING=1 "$REPO_ROOT/scripts/headless-shell.sh" \
        --extension coppy-test-source@smlblr.github.io --log "$ARCHIVE_DIR/shell_e10_$case.log" "$@" -- \
        env E2E_ARCHIVE_DIR="$ARCHIVE_DIR" COPPY_TEST_BIN="$COPPY_TEST_BIN" \
        GSETTINGS_SCHEMA_DIR="$GSETTINGS_SCHEMA_DIR" ${COPPY_E10_LANGUAGE:+COPPY_E10_LANGUAGE="$COPPY_E10_LANGUAGE"} \
        ${E10_LOCALE_ENV:-} bash "$SCRIPT_DIR/e10-case.sh" "$case" || code=$?
    [[ "$code" == 0 ]] || { echo "E10 case $case exited $code" >&2; exit "$code"; }
    echo "  E10 $case passed"
}

# 1. Not installed: no extension anywhere.
run_case not-installed --no-extension
# 2. Installed after the shell started: the case copies the extension in itself.
run_case installed-this-session --no-extension
# 3. Installed, not in enabled-extensions.
run_case disabled --install-disabled
# 4. A copy answering protocol 3 (the accepted range is {N-1, N} = {1}).
mkdir -p "$TMP_DIR/skew"
cp -r "$REPO_ROOT/$EXT" "$TMP_DIR/skew/"
sed -i 's/^export const PROTOCOL_VERSION = 1;/export const PROTOCOL_VERSION = 3;/' "$TMP_DIR/skew/coppy@smlblr.github.io/protocol.js"
grep -q 'PROTOCOL_VERSION = 3;' "$TMP_DIR/skew/coppy@smlblr.github.io/protocol.js"
run_case protocol-skew --no-extension --extension-source "$TMP_DIR/skew/coppy@smlblr.github.io" --ready-name "$BRIDGE_NAME"
# 5. A copy that lists only another GNOME major: the shell reports OUT_OF_DATE.
mkdir -p "$TMP_DIR/old"
cp -r "$REPO_ROOT/$EXT" "$TMP_DIR/old/"
sed -i 's/"shell-version": \[[^]]*\]/"shell-version": ["49"]/' "$TMP_DIR/old/coppy@smlblr.github.io/metadata.json"
grep -q '"shell-version": \["49"\]' "$TMP_DIR/old/coppy@smlblr.github.io/metadata.json"
run_case not-runnable --no-extension --extension-source "$TMP_DIR/old/coppy@smlblr.github.io"

# The banner goes through gettext: condition 1 again under LANGUAGE=tr with the built catalogues.
LOCALES="$("$REPO_ROOT/scripts/i18n/build.sh" | tail -n 1)"
printf '\n## not-installed in Turkish (LANGUAGE=tr)\n' >>"$RESULTS"
COPPY_E10_LANGUAGE=tr E10_LOCALE_ENV="LANG=en_US.UTF-8 LC_ALL=en_US.UTF-8 LANGUAGE=tr COPPY_LOCALEDIR=$LOCALES" \
    run_case not-installed --no-extension

echo "  E10 passed: $RESULTS"
