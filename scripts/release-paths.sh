#!/usr/bin/env bash
# A release binary must hold no path into the source or target tree it was built in (TASK-4.1.1):
# a package installs it where neither exists. With no argument it builds `--release` first and
# checks that binary; `release-paths.sh <binary> <forbidden-prefix>...` checks another one (the
# packaged binary, built under /src in a container). Registry and toolchain paths are not ours.
set -euo pipefail
cd "$(dirname "$0")/.."

if [[ $# -eq 0 ]]; then
    cargo build --release --locked -p coppy
    target="$(scripts/target-dir.sh)"
    binary="$target/release/coppy"
    forbidden=("$PWD" "$target")
else
    binary="$1"
    shift
    forbidden=("$@")
fi
[[ -f "$binary" ]] || { echo "release-paths.sh: no binary at $binary" >&2; exit 2; }
[[ ${#forbidden[@]} -gt 0 ]] || { echo "release-paths.sh: no forbidden prefix given" >&2; exit 2; }

strings=$(strings -a "$binary")
status=0
for prefix in "${forbidden[@]}"; do
    # grep exits 1 for "no match", which is the pass; 2 is an error, which is not.
    rc=0
    hits=$(grep -F -e "$prefix" <<<"$strings") || rc=$?
    if [[ $rc -eq 0 ]]; then
        echo "release-paths.sh: $binary holds a path under $prefix:" >&2
        sort -u <<<"$hits" | cut -c1-300 | head -20 >&2
        status=1
    elif [[ $rc -ne 1 ]]; then
        echo "release-paths.sh: grep failed ($rc) on $binary" >&2
        status=2
    fi
done
[[ $status -eq 0 ]] && echo "release-paths.sh: $binary holds no path under ${forbidden[*]}"
exit $status
