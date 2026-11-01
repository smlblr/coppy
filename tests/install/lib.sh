#!/usr/bin/env bash
# Shared by the install tests (TASK-4.4.2, TASK-4.4.3): calls into the test VM's live session over SSH,
# and a clock that is the VM's own (every timestamp is `date +%s.%N` run inside the VM, or a monotonic
# time of a VM event converted with the VM's boot time). The VM comes from scripts/vm/create.sh --test-source.
INSTALL_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$INSTALL_DIR/../.." && pwd)"
# shellcheck source=../../scripts/vm/lib.sh
source "$REPO_ROOT/scripts/vm/lib.sh"

TS_DEST=io.github.smlblr.CoppyTestSource
TS_OBJ=/io/github/smlblr/CoppyTestSource
TS_IFACE=io.github.smlblr.CoppyTestSource1
EXT_UUID='coppy@smlblr.github.io'

# ts <Method> [gdbus args…]: arguments are GVariant text, so a string is quoted: ts FocusWindow "'title'".
# A call on the test source in the VM's session (stdout: gdbus' reply).
ts() {
    local m="$1"
    shift
    vm_ssh "$VM_SESSION_ENV gdbus call --session --dest $TS_DEST --object-path $TS_OBJ --method $TS_IFACE.$m $( (($#)) && printf '%q ' "$@")"
}

# gnome_ext <Method> [args…]: org.gnome.Shell.Extensions (the same calls the app's Enable button makes).
gnome_ext() {
    local m="$1"
    shift
    vm_ssh "$VM_SESSION_ENV gdbus call --session --dest org.gnome.Shell.Extensions --object-path /org/gnome/Shell/Extensions --method org.gnome.Shell.Extensions.$m $( (($#)) && printf '%q ' "$@")"
}

# editor_title: the exact title of the Text Editor window opened on ~/e11-target.txt (it differs by version).
editor_title() {
    ts WindowApps | python3 -c 'import re, sys
m = re.search(r"(?:^\(.|\\n)([^|\\]*e11-target[^|\\]*)\|org\.gnome\.TextEditor", sys.stdin.read())
print(m.group(1) if m else "")'
}

# vm_now: the VM's clock, seconds.nanoseconds.
vm_now() { vm_ssh 'date +%s.%N'; }

# vm_boot_epoch: the VM's boot time as epoch seconds, to turn `…Monotonic` microseconds into epoch.
vm_boot_epoch() { vm_ssh 'awk -v n="$(date +%s.%N)" "{printf \"%.3f\", n - \$1}" /proc/uptime'; }

# mono_to_epoch <boot_epoch> <microseconds>
mono_to_epoch() { awk -v b="$1" -v m="$2" 'BEGIN{printf "%.3f", b + m / 1e6}'; }

# poll <timeout-s> <check run in the VM, with the session bus>: prints the VM epoch taken just before the
# check that first succeeded, or returns 1 on timeout.
poll() {
    local end=$((SECONDS + $1)) out
    while ((SECONDS < end)); do
        out="$(vm_ssh "$VM_SESSION_ENV t=\$(date +%s.%N); { $2; } >/dev/null 2>&1 && echo \$t" 2>/dev/null || true)"
        if [[ -n "$out" ]]; then
            echo "$out"
            return 0
        fi
        sleep 0.2
    done
    return 1
}

# vm_drive <line>…: keys through Mutter's RemoteDesktop (tests/e2e/live-drive.js, copied to ~ by create.sh).
vm_drive() {
    local lines=""
    for l in "$@"; do lines+="$l"$'\n'; done
    lines+=$'quit\n'
    printf '%s' "$lines" | vm_ssh "$VM_SESSION_ENV gjs -m ~/live-drive.js"
}

# fetch_shot <name> <local path>: a screenshot through the test source, copied back.
fetch_shot() {
    ts Screenshot "'/home/tester/$1.png'" >/dev/null
    vm_scp "vm:$1.png" "$2"
}

# logout_and_wait: logs the session out (autologin brings the next one) and prints the new session id.
# No SSH for the first 12 s, so the user manager stops with the session as it does for a person
# (a polling login would keep it alive and hide a unit that does not restart).
logout_and_wait() {
    local old
    old="$(vm_session_id)"
    vm_ssh "$VM_SESSION_ENV gnome-session-quit --logout --no-prompt" >/dev/null 2>&1 || true
    sleep "${COPPY_LOGOUT_QUIET:-12}"
    vm_wait_session "$old" 240
}

# vm_clean_coppy: the VM as if Coppy had never been installed for `tester`: the packages the last install
# set up are purged, the per-user data and settings go, the shell is restarted by one logout.
vm_clean_coppy() {
    vm_ssh "$VM_SESSION_ENV pkgs=\$(cat /var/tmp/apt-install.log /var/tmp/apt-a.log 2>/dev/null | grep '^Unpacking' | grep -v ' over ' | awk '{print \$2}' | cut -d: -f1 | sort -u | tr '\n' ' ');
        sudo DEBIAN_FRONTEND=noninteractive apt-get purge -y coppy \$pkgs >/dev/null 2>&1;
        pkill -x coppy; pkill -x gnome-text-edit; rm -rf ~/.local/share/coppy ~/.config/autostart/io.github.smlblr.Coppy-autostart.desktop ~/e11-target.txt /var/tmp/apt-install.log /var/tmp/apt-a.log;
        dconf reset -f /io/github/smlblr/Coppy/; dconf reset -f /org/gnome/shell/extensions/coppy/;
        gsettings set org.gnome.shell enabled-extensions \"['coppy-test-source@smlblr.github.io']\"; true"
    ! vm_ssh 'dpkg -s coppy >/dev/null 2>&1' || { echo "vm_clean_coppy: coppy is still installed" >&2; return 1; }
    logout_and_wait >/dev/null
}
