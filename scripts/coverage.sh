#!/usr/bin/env bash
# Coverage report. No threshold yet: thresholds bind from M1, when there is code to cover
# (CONSTITUTION §16). The private bus is required, so the bus tests run here too.
set -euo pipefail
cd "$(dirname "$0")/.."

dbus-run-session -- cargo llvm-cov --workspace --summary-only
