#!/usr/bin/env bash
# Shared by the test-VM scripts (TASK-4.4.1, ADR-022): where the VMs live, the guard on their disk,
# the per-target facts. `COPPY_VM_DIR` (default ~/VMs) holds `base/` (the vendors' cloud images)
# and `coppy/<target>/` (overlay, seed, key). Nothing else in that folder belongs to this project.
source "$(dirname "${BASH_SOURCE[0]}")/../local-env.sh"

VM_DIR="${COPPY_VM_DIR:-$HOME/VMs}"
VM_BASE="$VM_DIR/base"
VM_ROOT="$VM_DIR/coppy"
VM_CONNECT="qemu:///session"
VM_USER=tester

# Base image, host port of the forwarded SSH, the user-data template and the GNOME packages per target.
vm_target() {
    case "$1" in
        ubuntu-24.04) VM_IMAGE=ubuntu-24.04-server-cloudimg-amd64.img; VM_PORT=2224; VM_FAMILY=ubuntu ;;
        debian-13) VM_IMAGE=debian-13-genericcloud-amd64.qcow2; VM_PORT=2213; VM_FAMILY=debian ;;
        ubuntu-26.04) VM_IMAGE=ubuntu-26.04-server-cloudimg-amd64.img; VM_PORT=2226; VM_FAMILY=ubuntu ;;
        *) echo "target: ubuntu-24.04 | debian-13 | ubuntu-26.04" >&2; exit 2 ;;
    esac
    VM_NAME="coppy-$1"
    VM_DIR_T="$VM_ROOT/$1"
}

# With `COPPY_VM_MOUNT` set, the folder must resolve under that mount point and it must be mounted,
# or a VM would fill the home partition.
vm_guard() {
    local real
    real="$(readlink -f "$VM_DIR" 2>/dev/null || true)"
    if [[ ! -d "$real" ]]; then
        echo "vm: $VM_DIR does not exist." >&2
        exit 3
    fi
    if [[ -n "${COPPY_VM_MOUNT:-}" ]] && { [[ "$real" != "$COPPY_VM_MOUNT"/* ]] || ! mountpoint -q "$COPPY_VM_MOUNT"; }; then
        echo "vm: $VM_DIR is not on the mounted $COPPY_VM_MOUNT; mount it and run again." >&2
        exit 3
    fi
}

# virt-install imports system modules: the user's own python3 has no `gi`.
vm_virt_install() { /usr/bin/python3 "$(command -v virt-install)" "$@"; }

vm_ssh_opts() {
    echo -n "-i $VM_DIR_T/id_ed25519 -p $VM_PORT -o BatchMode=yes -o IdentitiesOnly=yes -o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null -o LogLevel=ERROR -o ConnectTimeout=5 -o ServerAliveInterval=15"
}

# vm_ssh <command…>: a command in the VM as `tester`, on the session bus of its running session.
vm_ssh() {
    # shellcheck disable=SC2046
    ssh $(vm_ssh_opts) "$VM_USER@127.0.0.1" "$@"
}

vm_scp() { # vm_scp <from> <to> (either side `vm:path`)
    local a b
    a="${1/#vm:/$VM_USER@127.0.0.1:}"
    b="${2/#vm:/$VM_USER@127.0.0.1:}"
    # shellcheck disable=SC2046
    scp -q -r $(vm_ssh_opts | sed 's/-p /-P /') "$a" "$b"
}

# Peak load and package temperature while a VM works (the user browses meanwhile).
vm_sample() {
    local load temp
    load="$(cut -d' ' -f1 /proc/loadavg)"
    temp="$(sensors 2>/dev/null | awk '/Package id 0/ {gsub(/[+°C]/, "", $4); print $4; exit}')"
    echo "$(date +%s) load=$load temp=${temp:-?}"
}

# The session bus of `tester`'s running session, for commands sent over SSH.
VM_SESSION_ENV='export XDG_RUNTIME_DIR=/run/user/$(id -u) DBUS_SESSION_BUS_ADDRESS=unix:path=/run/user/$(id -u)/bus WAYLAND_DISPLAY=wayland-0;'

# The id of the graphical session of `tester` (empty until the autologin session exists).
vm_session_id() {
    vm_ssh 'loginctl list-sessions --no-legend | awk "\$3==\"tester\" {print \$1}" | while read -r s; do
        [ "$(loginctl show-session "$s" -p Type --value)" = wayland ] && echo "$s" && break; done' 2>/dev/null || true
}

# Wait until a wayland session of `tester` exists whose id differs from $1 (empty: any) and the shell
# owns its bus name; prints the new id. $2 is the limit in seconds.
vm_wait_session() {
    local old="${1:-}" limit="${2:-300}" end id
    end=$((SECONDS + limit))
    while ((SECONDS < end)); do
        id="$(vm_session_id)"
        if [[ -n "$id" && "$id" != "$old" ]] && vm_ssh "$VM_SESSION_ENV gdbus call --session --dest org.freedesktop.DBus --object-path /org/freedesktop/DBus --method org.freedesktop.DBus.NameHasOwner org.gnome.Shell" 2>/dev/null | grep -q true; then
            echo "$id"
            return 0
        fi
        sleep 3
    done
    return 1
}
