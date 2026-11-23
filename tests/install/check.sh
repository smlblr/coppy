#!/usr/bin/env bash
# Assertions that do not stop a VM run (TASK-5.1.1): the run goes on to its cleanup, then fails.
# The sourcing script sets REC (its record file) before the first check.
CHECK_FAILED=0

# check <message> <command…>: a false command writes **FAILED: <message>** to $REC and marks the run failed.
check() {
    local message="$1"
    shift
    if ! "$@"; then
        printf '\n**FAILED: %s**\n' "$message" >>"$REC"
        echo "check: FAILED: $message" >&2
        CHECK_FAILED=1
    fi
}

# checks_exit_code <code>: <code>, or 1 when a check failed.
checks_exit_code() {
    if [[ "$CHECK_FAILED" != 0 && "${1:-0}" == 0 ]]; then
        echo 1
    else
        echo "${1:-0}"
    fi
}
