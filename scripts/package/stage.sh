#!/usr/bin/env bash
# Stages what `cargo deb` packs from build outputs (TASK-4.1.3), under <target dir>/release/package-stage:
#   locale/<code>/LC_MESSAGES/coppy.mo   from po/*.po
#   extension/                           the GNOME extension plus its compiled schema
#   copyright                            the machine-readable copyright file
# The repository is mounted read-only in the build container, so nothing is written next to the sources.
set -euo pipefail
cd "$(dirname "$0")/../.."

target="$(scripts/target-dir.sh)"
stage="$target/release/package-stage"
rm -rf -- "${stage:?}"
mkdir -p "$stage/locale" "$stage/extension"

while read -r code; do
    mkdir -p "$stage/locale/$code/LC_MESSAGES"
    msgfmt --check -o "$stage/locale/$code/LC_MESSAGES/coppy.mo" "po/$code.po"
done <po/LINGUAS

extension=gnome-extension/coppy@smlblr.github.io
cp -r "$extension/compat.js" "$extension/extension.js" "$extension/metadata.json" "$extension/placement.js" \
    "$extension/protocol.js" "$extension/schemas" "$stage/extension/"
# The skew package's extension reports protocol 2, substituted in this staging copy only (TASK-4.4.3).
if [[ -n "${COPPY_SKEW:-}" ]]; then
    sed -i 's/^export const PROTOCOL_VERSION = 1;/export const PROTOCOL_VERSION = 2;/' "$stage/extension/protocol.js"
    grep -q '^export const PROTOCOL_VERSION = 2;' "$stage/extension/protocol.js"
fi
glib-compile-schemas --strict "$stage/extension/schemas"

scripts/package/copyright.sh "$stage/copyright"
echo "$stage"
