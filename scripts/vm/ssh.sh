#!/usr/bin/env bash
# scripts/vm/ssh.sh <target> -- <command…>: a command in the test VM as `tester`, on its session bus.
# No command opens a shell. The key is the VM's own, under ~/VMs/coppy/<target>/.
set -euo pipefail
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck source=lib.sh
source "$SCRIPT_DIR/lib.sh"
target="${1:-}"
vm_target "$target"
vm_guard
shift
[[ "${1:-}" == "--" ]] && shift
if (($# == 0)); then
    # shellcheck disable=SC2046
    exec ssh $(vm_ssh_opts) "$VM_USER@127.0.0.1"
fi
vm_ssh "$VM_SESSION_ENV $*"
