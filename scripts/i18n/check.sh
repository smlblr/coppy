#!/usr/bin/env bash
# The translation check of verify.sh (TASK-3.4.2): see check.py.
set -euo pipefail
cd "$(dirname "$0")/../.."
exec python3 scripts/i18n/check.py
