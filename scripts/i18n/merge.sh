#!/usr/bin/env bash
# After a string changes in the code: re-extract the .pot, then re-apply Maccy's texts to every .po,
# carrying the machine translations already there (a changed msgid arrives empty — translate it
# into all 42 locales, po/README.md). An unchanged .pot changes no file.
set -euo pipefail
cd "$(dirname "$0")/../.."
python3 scripts/i18n/extract.py
python3 scripts/i18n/maccy_to_po.py
scripts/i18n/desktop.sh
