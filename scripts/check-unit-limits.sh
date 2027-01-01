#!/usr/bin/env bash
# What coppy.service allows, on Coppy and on what it starts (C-097): the other checks run the binary
# outside systemd, so a limit in the unit that breaks image loading or an opened browser passes them.
#   check-unit-limits.sh [unit file]   default: packaging/systemd/coppy.service
set -euo pipefail
cd "$(dirname "$(realpath "${BASH_SOURCE[0]}")")/.."
unit="$(realpath "${1:-packaging/systemd/coppy.service}")"

# The [Service] lines that are limits, not how the service starts.
props=()
while IFS= read -r line; do props+=(-p "$line"); done < <(
    sed -n '/^\[Service\]/,/^\[/p' "$unit" | grep -E '^[A-Za-z]+=' |
        grep -vE '^(Type|BusName|Exec[A-Za-z]*|Restart[A-Za-z]*)=' || true
)
echo "limits under test: ${props[*]:-none}"
run() { systemd-run --user --wait --collect --pipe -q --working-directory="$PWD" -E PATH="$PATH" ${props[@]+"${props[@]}"} "$@"; }

failed=0
# A browser opened from About is Coppy's child: it needs the network and its own sandbox helper.
run python3 -c '
import socket
socket.socket(socket.AF_INET, socket.SOCK_STREAM).close()
status = dict(line.rstrip("\n").split(":\t", 1) for line in open("/proc/self/status") if ":\t" in line)
assert status["NoNewPrivs"] == "0", "NoNewPrivs is set"
' || { echo "FAIL: a program Coppy starts gets no network or no new privileges" >&2; failed=1; }
# The image loaders run in a sandbox of their own, which needs more than the bus (E3: a row thumbnail).
run tests/e2e/run.sh e3 || { echo "FAIL: E3 under the unit's limits" >&2; failed=1; }

if [[ $failed -eq 0 ]]; then echo "check-unit-limits.sh: OK"; else echo "check-unit-limits.sh: FAILED" >&2; fi
exit "$failed"
