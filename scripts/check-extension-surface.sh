#!/usr/bin/env bash
# The extension's review budget is its shell API surface, not its line count (ADR-012).
# Fails when extension.js uses a shell-facing symbol missing from gnome-extension/shell-api-surface.txt,
# when the list names one no longer used, or when a pure module imports anything.
set -euo pipefail
export LC_ALL=C
cd "$(dirname "$0")/.."

EXT_DIR="gnome-extension/linuxxy@smlblr.github.io"
LIST="gnome-extension/shell-api-surface.txt"

# All three modules count: the pure ones get shell objects passed in. Comment lines carry addresses, not API use.
code="$(cat "$EXT_DIR"/{extension,protocol,placement}.js | grep -vE '^\s*(//|\*|/\*)' || true)"
namespaces='Meta|Clutter|Shell|St|IBus|Gio|GioUnix|GLib|GObject|Gdk|Mtk'

used="$(
    {
        grep -oE "^import .* from '(gi|resource)://[^']+'" <<<"$code" | sed -E "s/.*'(.*)'/import:\1/"
        grep -oE "\b($namespaces)\.[A-Za-z_][A-Za-z0-9_]*(\.[A-Z_][A-Za-z0-9_]*)?" <<<"$code"
        grep -oE "\bglobal\.[a-z_]+" <<<"$code"
        grep -oE "\bMain\.[A-Za-z_]+(\.[A-Za-z_]+)?" <<<"$code"
        # GObject-introspected methods are snake_case; the extension's own methods are camelCase.
        sed -E "s/\b($namespaces)\.[A-Za-z_0-9.]+//g" <<<"$code" | grep -oE "\.[a-z]+_[a-z0-9_]+(\?\.)?\(" | sed -E 's/^\.([a-z0-9_]+).*/method:\1/'
        tr '\n' ' ' <<<"$code" | grep -oE "connect(_after)?\(\s*'[a-z:-]+'" | sed -E "s/.*'(.*)'/signal:\1/"
        true
    } | sort -u
)"
listed="$(grep -vE '^\s*(#|$)' "$LIST" | sort -u || true)"

status=0
unlisted="$(comm -23 <(printf '%s\n' "$used") <(printf '%s\n' "$listed"))"
stale="$(comm -13 <(printf '%s\n' "$used") <(printf '%s\n' "$listed"))"
if [[ -n "$unlisted" ]]; then
    echo "FAIL: shell API used but not in $LIST (add it with the task that needs it):" >&2
    printf '  %s\n' $unlisted >&2
    status=1
fi
if [[ -n "$stale" ]]; then
    echo "FAIL: listed in $LIST but no longer used (remove it):" >&2
    printf '  %s\n' $stale >&2
    status=1
fi
for pure in protocol.js placement.js; do
    if grep -qE '^\s*import\b' "$EXT_DIR/$pure"; then
        echo "FAIL: $pure must stay pure (no imports), it is unit-tested under plain gjs" >&2
        status=1
    fi
done
[[ "$status" -eq 0 ]] && echo "extension shell API surface: $(wc -l <<<"$used") symbols, all listed"
exit "$status"
