#!/usr/bin/env bash
# The translation check of verify.sh (TASK-3.4.2): see check.py.
set -euo pipefail
cd "$(dirname "$0")/../.."
scripts/i18n/desktop.sh --check
exec python3 scripts/i18n/check.py
