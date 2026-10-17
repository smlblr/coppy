#!/usr/bin/env bash
# Coverage report; extra arguments go to `cargo llvm-cov`, e.g. `--fail-under-lines 80`, which the
# M1 gate passes (CONSTITUTION §16). The private bus is required, so the bus tests run here too.
set -euo pipefail
cd "$(dirname "$0")/.."

dbus-run-session -- cargo llvm-cov --workspace --summary-only "$@"
