#!/usr/bin/env bash
# Compiles every po/<code>.po into <target dir>/locale/<code>/LC_MESSAGES/coppy.mo and prints that
# directory as the last line: `COPPY_LOCALEDIR=$(scripts/i18n/build.sh | tail -n 1) cargo run -p coppy`.
set -euo pipefail
cd "$(dirname "$0")/../.."

out="$(scripts/target-dir.sh)/locale"
while read -r code; do
    mkdir -p "$out/$code/LC_MESSAGES"
    msgfmt --check -o "$out/$code/LC_MESSAGES/coppy.mo" "po/$code.po"
done <po/LINGUAS
mkdir -p "$out/applications"
msgfmt --desktop --template=crates/app/data/io.github.smlblr.Coppy.desktop.in -d po \
    --keyword --keyword=Comment --keyword=GenericName --keyword=Keywords -o "$out/applications/io.github.smlblr.Coppy.desktop"
echo "$out"
