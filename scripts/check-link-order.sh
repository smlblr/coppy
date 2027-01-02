#!/usr/bin/env bash
# gtk4-layer-shell works only when it loads before libwayland-client (ADR-024): the executable may not ask for
# libwayland-client ahead of it. Without an argument it reads the release build.
#   scripts/check-link-order.sh [executable]
set -euo pipefail
cd "$(dirname "$(realpath "${BASH_SOURCE[0]}")")/.."
binary="${1:-$(scripts/target-dir.sh)/release/coppy}"
[[ -f "$binary" ]] || { echo "check-link-order.sh: no executable at $binary — build it first" >&2; exit 2; }
needed="$(readelf -d "$binary" | sed -n 's/.*(NEEDED).*\[\(.*\)\]/\1/p')"
shell="$(grep -n '^libgtk4-layer-shell' <<<"$needed" | cut -d: -f1 || true)"
client="$(grep -n '^libwayland-client' <<<"$needed" | cut -d: -f1 || true)"
[[ -n "$shell" ]] || { echo "Failed: $binary does not link libgtk4-layer-shell" >&2; exit 1; }
if [[ -n "$client" ]] && ((client < shell)); then
    echo "Failed: libwayland-client loads before libgtk4-layer-shell in $binary" >&2
    exit 1
fi
echo "link order: libgtk4-layer-shell is library $shell, libwayland-client ${client:-is not asked for directly}"
