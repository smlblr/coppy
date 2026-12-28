#!/usr/bin/env bash
# The extension's review budget is its shell API surface, not its line count (ADR-012).
# Fails when extension.js uses a shell-facing symbol missing from gnome-extension/shell-api-surface.txt,
# when the list names one no longer used, or when a pure module imports anything.
#   check-extension-surface.sh --report [target|host]...   resolves every listed symbol in each headless shell (TASK-4.3.1)
set -euo pipefail
source "$(dirname "$(realpath "${BASH_SOURCE[0]}")")/target-exec.sh"; coppy_desktop_gate gnome-only "the GNOME Shell extension's API surface"
export LC_ALL=C
cd "$(dirname "$0")/.."

EXT_DIR="gnome-extension/coppy@smlblr.github.io"
LIST="gnome-extension/shell-api-surface.txt"

if [[ "${1:-}" == --report ]]; then
    shift
    [[ $# -gt 0 ]] || { echo "usage: $0 --report ubuntu-24.04|debian-13|ubuntu-26.10|host ..." >&2; exit 2; }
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
    # The markers must say what each shell reported: a `# 50+` symbol absent before 50 and present from it,
    # a `# until 50` one the reverse,
    # an unmarked one present everywhere (a JS-only signal reports "js" and is skipped).
    python3 - "$LIST" "${results[@]}" <<'PY' || { rm -f "${results[@]}"; exit 1; }
import json, re, sys
first, last = {}, {}
for line in open(sys.argv[1]):
    m = re.match(r"^(\S+)(?:\s+#\s*(?:(\d+)\+|until (\d+)))?", line)
    if m and not line.lstrip().startswith("#"):
        first[m.group(1)] = int(m.group(2) or 0)
        last[m.group(1)] = int(m.group(3) or 999)
bad = []
for path in sys.argv[2:]:
    data = json.load(open(path))
    major = int(data["version"].split(".")[0])
    for symbol, found in data["results"].items():
        if found == "js":
            continue
        if found != (first[symbol] <= major <= last[symbol]):
            bad.append(f"{symbol} on GNOME {major}: found={found}, marker says {first[symbol]}..{last[symbol]}")
for line in bad:
    print("FAIL: " + line, file=sys.stderr)
sys.exit(1 if bad else 0)
PY
    rm -f "${results[@]}"
    exit 0
fi


# All four modules count: the pure ones get shell objects passed in. Comment lines carry addresses, not API use.
code="$(cat "$EXT_DIR"/{extension,protocol,placement,compat}.js | grep -vE '^\s*(//|\*|/\*)' || true)"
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
# `symbol  # 50+` names the first major that has it, `# until 50` the last (TASK-4.3.2): the marker is not part of the symbol.
listed="$(grep -vE '^\s*(#|$)' "$LIST" | sed -E 's/\s+#.*$//' | sort -u || true)"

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
# A marked symbol may be used by compat.js alone: extension.js reads no version (TASK-4.3.2).
ext_code="$(grep -vE '^\s*(//|\*|/\*)' "$EXT_DIR/extension.js" || true)"
while read -r symbol; do
    case "$symbol" in
        method:*) pattern="\.${symbol#method:}\(" ;;
        signal:*) pattern="'${symbol#signal:}'" ;;
        *) pattern="\b${symbol//./\\.}\b" ;;
    esac
    if grep -qE "$pattern" <<<"$ext_code"; then
        echo "FAIL: extension.js uses $symbol, which not every shell has: call it through compat.js" >&2
        status=1
    fi
done < <(sed -nE 's/^(\S+)\s+#\s*([0-9]+\+|until [0-9]+).*$/\1/p' "$LIST")
for pure in protocol.js placement.js; do
    if grep -qE '^\s*import\b' "$EXT_DIR/$pure"; then
        echo "FAIL: $pure must stay pure (no imports), it is unit-tested under plain gjs" >&2
        status=1
    fi
done
[[ "$status" -eq 0 ]] && echo "extension shell API surface: $(wc -l <<<"$used") symbols, all listed"
exit "$status"
