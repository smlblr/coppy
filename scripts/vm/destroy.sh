#!/usr/bin/env bash
# scripts/vm/destroy.sh <target>: stops and undefines the test VM and removes ~/VMs/coppy/<target>/.
# The base images in ~/VMs/base/ stay for the next run.
set -euo pipefail
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck source=lib.sh
source "$SCRIPT_DIR/lib.sh"
target="${1:-}"
vm_target "$target"
vm_guard
virsh -c "$VM_CONNECT" destroy "$VM_NAME" >/dev/null 2>&1 || true
virsh -c "$VM_CONNECT" undefine "$VM_NAME" --remove-all-storage --managed-save --snapshots-metadata >/dev/null 2>&1 || true
# Only this project's folder, never anything else in the VM directory.
case "$VM_DIR_T" in
    "$VM_ROOT"/ubuntu-24.04 | "$VM_ROOT"/debian-13 | "$VM_ROOT"/ubuntu-26.04) rm -rf -- "$VM_DIR_T" ;;
esac
if virsh -c "$VM_CONNECT" list --all --name | grep -qx "$VM_NAME"; then
    echo "destroy.sh: $VM_NAME is still defined" >&2
    exit 1
fi
echo "destroyed $VM_NAME"
