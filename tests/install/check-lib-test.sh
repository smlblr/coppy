#!/usr/bin/env bash
# Exercises tests/install/check.sh without a VM (TASK-5.1.1): a passing check leaves the run green, a
# failing one is written to the record and turns the exit code to 1 after the cleanup still ran.
set -euo pipefail
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

run_case() { # <name> <expected exit> <check command…>
    local name="$1" want="$2"
    shift 2
    local rec="$tmp/$name.md" got
    set +e
    (
        REC="$rec"
        source "$here/check.sh"
        : >"$REC"
        finish() { echo cleanup-ran >>"$REC"; exit "$(checks_exit_code "${1:-0}")"; }
        check "$name" "$@"
        finish 0
    )
    got=$?
    set -e
    [[ "$got" == "$want" ]] || { echo "check-lib-test: $name exited $got, expected $want" >&2; exit 1; }
    grep -qx cleanup-ran "$rec" || { echo "check-lib-test: $name skipped the cleanup" >&2; exit 1; }
    if [[ "$want" == 1 ]]; then
        grep -qF "**FAILED: $name**" "$rec" || { echo "check-lib-test: $name did not record its failure" >&2; exit 1; }
    else
        ! grep -q FAILED "$rec" || { echo "check-lib-test: $name recorded a failure" >&2; exit 1; }
    fi
    echo "ok: $name (exit $got)"
}

run_case passes 0 true
run_case fails 1 false
run_case restart-within-2s 1 awk 'BEGIN{exit !(9.1 - 1.0 <= 2.0)}'
run_case inactive-after-login 0 test inactive = inactive
echo "check-lib-test: all cases passed"
