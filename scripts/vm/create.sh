#!/usr/bin/env bash
# Creates one test VM from the target's cloud image and boots it into a GNOME Wayland session with
# autologin (TASK-4.4.1, ADR-022): overlay + cloud-init seed under ~/VMs/coppy/<target>/, 4 vCPUs,
# 4 GB, SSH forwarded to 127.0.0.1:<port> through QEMU's user network, `qemu:///session`, no root.
#   scripts/vm/create.sh <target> [--test-source]
# `--test-source` puts the test-source extension (tests/support) into `tester`'s ~/.local only, enables
# it and logs out once so it is loaded (TASK-4.4.2). One VM at a time. Destroy with destroy.sh.
set -euo pipefail
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"
# shellcheck source=lib.sh
source "$SCRIPT_DIR/lib.sh"

target="${1:-}"
test_source=""
[[ "${2:-}" == "--test-source" ]] && test_source=1
vm_target "$target"
vm_guard
[[ -f "$VM_BASE/$VM_IMAGE" ]] || { echo "create.sh: $VM_BASE/$VM_IMAGE is missing (MS-04 lists the downloads and their checksums)" >&2; exit 2; }
others="$(virsh -c "$VM_CONNECT" list --all --name | grep '^coppy-' || true)"
[[ -z "$others" ]] || { echo "create.sh: one VM at a time, found: $others" >&2; exit 2; }
[[ ! -e "$VM_DIR_T" ]] || { echo "create.sh: $VM_DIR_T exists; run destroy.sh $target first" >&2; exit 2; }

mkdir -p "$VM_DIR_T"
chmod 700 "$VM_DIR_T"
log="$VM_DIR_T/create.log"
t_start=$(date +%s)
stamp() { echo "$(date +%s) $*" | tee -a "$log"; }
stamp "create $target start"

# Key and password: made per VM, kept only in this folder. The hash goes into the seed; the clear text is
# never written (SSH logs in by key and sudo asks for nothing).
ssh-keygen -q -t ed25519 -N '' -C "coppy-$target" -f "$VM_DIR_T/id_ed25519"
password="$(openssl rand -base64 18)"
hash="$(printf '%s' "$password" | openssl passwd -6 -stdin)"
unset password

template="$REPO_ROOT/packaging/vm/user-data.$VM_FAMILY.in"
pubkey="$(cat "$VM_DIR_T/id_ed25519.pub")"
sed -e "s|@PASSWORD_HASH@|$hash|" -e "s|@SSH_PUBKEY@|$pubkey|" "$template" >"$VM_DIR_T/user-data"
sed -e "s|@VM_NAME@|$VM_NAME|g" -e "s|@STAMP@|$t_start|" "$REPO_ROOT/packaging/vm/meta-data.in" >"$VM_DIR_T/meta-data"
unset hash
xorriso -as mkisofs -quiet -output "$VM_DIR_T/seed.iso" -volid cidata -joliet -rock "$VM_DIR_T/user-data" "$VM_DIR_T/meta-data"
qemu-img create -q -f qcow2 -F "$(qemu-img info --output=json "$VM_BASE/$VM_IMAGE" | python3 -c 'import json,sys; print(json.load(sys.stdin)["format"])')" \
    -b "$VM_BASE/$VM_IMAGE" "$VM_DIR_T/overlay.qcow2" 14G

# `--network none` plus QEMU's own user netdev: libvirt's session `user` interface cannot forward a port.
vm_virt_install --connect "$VM_CONNECT" --name "$VM_NAME" --import --osinfo generic \
    --memory 4096 --vcpus 4 \
    --disk "path=$VM_DIR_T/overlay.qcow2,format=qcow2,bus=virtio,cache=writeback" \
    --disk "path=$VM_DIR_T/seed.iso,device=cdrom" \
    --network none --graphics spice,listen=none --video virtio --sound none \
    --qemu-commandline="-netdev user,id=hn0,hostfwd=tcp:127.0.0.1:$VM_PORT-:22 -device virtio-net-pci,netdev=hn0,bus=pci.0,addr=0x13" \
    --noautoconsole >"$VM_DIR_T/virt-install.log" 2>&1 || { cat "$VM_DIR_T/virt-install.log" >&2; exit 1; }
stamp "domain started"

# The QEMU process inherits the libvirt session daemon's priority, started under this script's `nice`;
# record what it got (the desktop stays usable only while it is low).
pid="$(pgrep -f "guest=$VM_NAME," | head -n 1 || true)"
[[ -z "$pid" ]] || stamp "qemu pid $pid nice $(ps -o ni= -p "$pid" | tr -d ' ')"

# The provisioning (package download and install, then a reboot) is the heavy step: sample it.
peak_load=0
peak_temp=0
end=$((SECONDS + ${COPPY_VM_PROVISION_LIMIT:-3000}))
session=""
while ((SECONDS < end)); do
    s="$(vm_sample)"
    echo "$s" >>"$VM_DIR_T/load.log"
    load="$(sed -n 's/.*load=\([0-9.]*\).*/\1/p' <<<"$s")"
    temp="$(sed -n 's/.*temp=\([0-9.]*\).*/\1/p' <<<"$s")"
    peak_load="$(awk -v a="$peak_load" -v b="$load" 'BEGIN{print (b>a)?b:a}')"
    [[ -n "$temp" ]] && peak_temp="$(awk -v a="$peak_temp" -v b="$temp" 'BEGIN{print (b>a)?b:a}')"
    if session="$(vm_wait_session "" 20)"; then break; fi
done
[[ -n "$session" ]] || { stamp "no wayland session of tester within the limit"; exit 1; }
t_ready=$(date +%s)
stamp "session $session wayland, shell up"

if [[ -n "$test_source" ]]; then
    ext=coppy-test-source@smlblr.github.io
    vm_ssh 'mkdir -p ~/.local/share/gnome-shell/extensions ~/.config/environment.d'
    vm_scp "$REPO_ROOT/tests/support/$ext" vm:.local/share/gnome-shell/extensions/
    vm_scp "$REPO_ROOT/tests/e2e/live-drive.js" vm:live-drive.js
    # The test source refuses to enable without COPPY_SHELL_LOG; environment.d reaches the shell at login.
    # An open SSH login keeps the user manager alive, and it reads environment.d only when it starts: set the
    # variable in the running manager as well, so the shell started by the logout below has it.
    vm_ssh "printf 'COPPY_SHELL_LOG=/home/tester/coppy-shell-test.log\n' >~/.config/environment.d/coppy-test.conf; systemctl --user set-environment COPPY_SHELL_LOG=/home/tester/coppy-shell-test.log"
    vm_ssh "$VM_SESSION_ENV gsettings set org.gnome.shell disable-user-extensions false; gsettings set org.gnome.shell enabled-extensions \"['$ext']\""
    vm_ssh "$VM_SESSION_ENV gnome-session-quit --logout --no-prompt" || true
    sleep 5
    session="$(vm_wait_session "$session" 300)" || { stamp "no session after the test-source logout"; exit 1; }
    # The shell answers a few seconds after the session shows: ask for up to a minute (the M4 gate's first VM
    # failed a single early ask while the extension was loading).
    ask_test_source() {
        vm_ssh "$VM_SESSION_ENV gdbus call --session --dest io.github.smlblr.CoppyTestSource --object-path /io/github/smlblr/CoppyTestSource --method io.github.smlblr.CoppyTestSource1.WindowApps" >/dev/null 2>&1
    }
    for _ in $(seq 1 30); do ask_test_source && break; sleep 2; done
    ask_test_source || { stamp "the test source does not answer"; exit 1; }
    stamp "test source loaded in session $session"
fi

du_overlay="$(du -h --apparent-size "$VM_DIR_T/overlay.qcow2" | cut -f1)"
du_used="$(du -h "$VM_DIR_T/overlay.qcow2" | cut -f1)"
{
    echo "target=$target provisioning_s=$((t_ready - t_start)) peak_load=$peak_load peak_temp_c=$peak_temp"
    echo "overlay_virtual=$du_overlay overlay_on_disk=$du_used base_bytes=$(stat -c %s "$VM_BASE/$VM_IMAGE")"
} | tee -a "$log"
echo "ready: scripts/vm/ssh.sh $target -- gnome-shell --version"
