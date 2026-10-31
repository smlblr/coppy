#!/usr/bin/env bash
# Coverage report; extra arguments go to `cargo llvm-cov`, e.g. `--fail-under-lines 80`, which the
# M1 gate passes (CONSTITUTION §16). The private bus is required, so the bus tests run here too.
# The spawn-path test needs `coppy-cli/test-app`, so it runs with the workspace (app1.rs counts it).
# Then the M3 gate's per-file floors are checked from the same profile data.
set -euo pipefail
cd "$(dirname "$0")/.."

dbus-run-session -- cargo llvm-cov --workspace --features coppy-cli/test-app --summary-only "$@"
json="$(mktemp -t coppy-coverage.XXXXXX.json)"
trap 'rm -f "$json"' EXIT
cargo llvm-cov report --json --summary-only --output-path "$json"
python3 scripts/coverage-check.py "$json"
