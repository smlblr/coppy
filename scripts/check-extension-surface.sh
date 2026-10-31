#!/usr/bin/env bash
# The extension's review budget is its shell API surface, not its line count (ADR-012).
# Fails when extension.js uses a shell-facing symbol missing from gnome-extension/shell-api-surface.txt,
# when the list names one no longer used, or when a pure module imports anything.
#   check-extension-surface.sh --report [target|host]...   resolves every listed symbol in each headless shell (TASK-4.3.1)
set -euo pipefail
export LC_ALL=C
cd "$(dirname "$0")/.."

if [[ "${1:-}" == --report ]]; then
    shift
    [[ $# -gt 0 ]] || { echo "usage: $0 --report ubuntu-24.04|debian-13|host ..." >&2; exit 2; }
    results=()
    for target in "$@"; do
        args=()
        [[ "$target" == host ]] || args=(--target "$target")
        file="$(mktemp)"
        scripts/headless-shell.sh "${args[@]}" --no-extension --extension coppy-surface-probe@smlblr.github.io \
            --ready-name io.github.smlblr.Coppy.SurfaceProbe \
            -- bash -c 'cat "$XDG_RUNTIME_DIR/coppy-surface.json"' >"$file"
        results+=("$file")
    done
    jq -rs '
        (map(.version | split(".")[0])) as $majors
        | (.[0].results | keys) as $keys
        | "| symbol | " + ($majors | map("GNOME " + .) | join(" | ")) + " |",
          "|---|" + ($majors | map("---") | join("|")) + "|",
          ($keys[] as $k | "| `\($k)` | " + ([.[] | .results[$k] | if . == true then "yes" elif . == false then "**no**" else tostring end] | join(" | ")) + " |")
    ' "${results[@]}"
    rm -f "${results[@]}"
    exit 0
fi

EXT_DIR="gnome-extension/coppy@smlblr.github.io"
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
