#!/usr/bin/env bash
# Prints Cargo's target directory (it honours CARGO_TARGET_DIR), so a check runs the binary it
# just built and never a stale or foreign one (Phase-1.3 test review, finding 3).
set -euo pipefail
cd "$(dirname "$0")/.."
cargo metadata --format-version 1 --no-deps --offline |
    python3 -c 'import json, sys; print(json.load(sys.stdin)["target_directory"])'
