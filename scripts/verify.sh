#!/usr/bin/env bash
# The core verification sequence (AGENTS.md → Project parameters → Core verification).
# Stop at the first failure with its exit code; never pipe a step through tail/grep.
set -euo pipefail
cd "$(dirname "$0")/.."
source scripts/local-env.sh

echo "== cargo fmt"
cargo fmt --all --check

echo "== cargo clippy"
cargo clippy --workspace --all-targets -- -D warnings

echo "== cargo deny (known vulnerabilities, licences, sources: deny.toml)"
if command -v cargo-deny >/dev/null; then
    cargo deny fetch >/dev/null 2>&1 || echo "verify.sh: no network, checking against the last advisory database"
    cargo deny --offline --log-level error check
else
    echo "verify.sh: SKIPPED, cargo-deny is not installed (cargo install cargo-deny --locked)"
fi

echo "== cargo test"
dbus-run-session -- cargo test --workspace -- --test-threads=1

echo "== cargo test (the CLI's spawn path, which needs its helper binary)"
dbus-run-session -- cargo test -p coppy-cli --features test-app -- --test-threads=1

echo "== cargo test --release (the arms a package's binary takes: #[cfg(not(debug_assertions))])"
dbus-run-session -- cargo test --release -p coppy --bin coppy tray::tests -- --test-threads=1

echo "== cargo test (the upgrade-skew build's accepted range, TASK-4.4.3: {1, 2} accepted, 3 refused)"
skew_out="$(dbus-run-session -- cargo test -p coppy-desktop --features protocol-skew-test --test bridge_state classify_ -- --test-threads=1 2>&1)" || { echo "$skew_out"; exit 1; }
echo "$skew_out" | grep -q "1 passed" || { echo "$skew_out"; echo "verify.sh: the skew range test did not run" >&2; exit 1; }

echo "== the install checks' record and exit code (TASK-5.1.1)"
tests/install/check-lib-test.sh

echo "== extension shell API surface"
scripts/check-extension-surface.sh

echo "== gjs"
gjs -m gnome-extension/tests/run.js

echo "== i18n scripts and catalogues"
python3 -m unittest discover -s scripts/i18n/tests
scripts/i18n/check.sh
scripts/i18n/build.sh >/dev/null
