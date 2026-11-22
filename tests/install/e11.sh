#!/usr/bin/env bash
# E11 (PROJECT-PLAN §17.2, §11.1): a clean VM of one target, `apt install` of that target's .deb, then
# the first paste from history, logout included, within two minutes. T0 is the VM's clock when apt starts,
# T1 the VM's clock when the pasted canary is seen in the editor. Then the lifecycle checks and the purge.
#   tests/install/e11.sh <target>
# The VM is made first by `scripts/vm/create.sh <target> --test-source` and stays up (destroy.sh removes it).
# A target over 120 s is a finding with its timeline, not a retry.
set -euo pipefail
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck source=lib.sh
source "$SCRIPT_DIR/lib.sh"
# shellcheck source=check.sh
source "$SCRIPT_DIR/check.sh"

target="${1:-}"
vm_target "$target"
vm_guard
source "$REPO_ROOT/scripts/local-env.sh"
ARCHIVE="${E11_ARCHIVE_DIR:-$COPPY_EVIDENCE_ROOT/$(date +%F)_TASK-4.4.2}"
mkdir -p "$ARCHIVE"
REC="$ARCHIVE/$target-e11.md"
deb="$(ls "$REPO_ROOT"/target-packages/"$target"/coppy_*.deb)"
CANARY="coppy-e11-canary-$RANDOM$RANDOM"
DECOY="coppy-e11-decoy-$RANDOM"

declare -A T
declare -a ORDER
mark() { T[$1]="$2"; ORDER+=("$1"); }
rec() { printf '%s\n' "$*" >>"$REC"; }
fail() { rec ""; rec "**FAILED: $***"; echo "e11: FAILED: $*" >&2; finish 1; }

pre_snapshot() {
    vm_ssh "sudo find / -xdev -type f -not -path '/proc/*' -not -path '/sys/*' -not -path '/run/*' -not -path '/tmp/*' \
        -not -path '/var/cache/*' -not -path '/var/lib/apt/*' -not -path '/var/lib/dpkg/*' -not -path '/var/log/*' \
        -not -path '/home/*' -not -path '/var/tmp/*' 2>/dev/null | sort >/var/tmp/pre.list; wc -l </var/tmp/pre.list"
}

finish() {
    local code="${1:-0}" t0="${T[t0]:-}"
    rec ""
    rec "## Timeline (VM clock; offsets from T0 = \`apt install\` starting)"
    rec ""
    rec "| Step | VM epoch | +s from T0 |"
    rec "|---|---|---|"
    local k
    for k in "${ORDER[@]}"; do
        rec "| $k | ${T[$k]} | $(awk -v a="${T[$k]}" -v b="$t0" 'BEGIN{ if (b=="") print "-"; else printf "%.2f", a - b }') |"
    done
    if [[ -n "${T[t1]:-}" && -n "$t0" ]]; then
        total="$(awk -v a="${T[t1]}" -v b="$t0" 'BEGIN{printf "%.1f", a - b}')"
        rec ""
        rec "**T1 − T0 = ${total} s** (limit 120 s): $(awk -v t="$total" 'BEGIN{print (t <= 120) ? "PASS" : "OVER THE LIMIT — a finding, not a retry"}')"
        awk -v t="$total" 'BEGIN{exit (t <= 120) ? 0 : 1}' || code=1
    fi
    code="$(checks_exit_code "$code")"
    echo "e11 $target: record $REC"
    exit "$code"
}

: >"$REC"
rec "# E11 — $target — $(date -Iseconds)"
rec ""
rec "- Package: \`$(basename "$deb")\` ($(stat -c %s "$deb") bytes), VM \`$VM_NAME\`, 4 vCPU / 4 GB."
rec "- Canary \`$CANARY\`, decoy \`$DECOY\` (the decoy is copied last, so the canary is row 2 and the paste comes from history)."
rec "- GNOME: $(vm_ssh 'gnome-shell --version' 2>&1)"
rec "- Session before install: $(vm_session_id)"
boot="$(vm_boot_epoch)"

echo "== snapshot before install"
rec "- Files before install: $(pre_snapshot)"
vm_scp "$deb" vm:coppy.deb

echo "== T0: apt install"
read -r t0 t_installed rc < <(vm_ssh 't0=$(date +%s.%N); sudo DEBIAN_FRONTEND=noninteractive apt-get install -y ./coppy.deb >/var/tmp/apt-install.log 2>&1; rc=$?; echo "$t0 $(date +%s.%N) $rc"')
mark t0 "$t0"
# Journal lines only from T0 on: the user manager (and its journal) outlives a logout and an earlier run.
JS="--since @${t0%.*}"
mark "apt install finished" "$t_installed"
[[ "$rc" == 0 ]] || fail "apt-get install exited $rc: $(vm_ssh 'tail -5 /var/tmp/apt-install.log')"
rec "- \`dpkg -l coppy\`: $(vm_ssh "dpkg -l coppy | tail -1")"
rec "- Packages apt installed besides coppy: $(vm_ssh "grep -c '^Setting up' /var/tmp/apt-install.log") (log lines \`Setting up\`)"
ext0="$(gnome_ext GetExtensionInfo "'$EXT_UUID'" 2>&1 || true)"
rec "- \`GetExtensionInfo\` right after install (session still the old one): \`${ext0:0:300}\`"

echo "== logout 1"
mark "logout 1 requested" "$(vm_now)"
session="$(logout_and_wait)" || fail "no session after the first logout"
mark "new session answers (shell owns its name)" "$(vm_now)"
sess_epoch="$(mono_to_epoch "$boot" "$(vm_ssh "loginctl show-session $session -p TimestampMonotonic --value")")"
mark "session $session started (logind)" "$sess_epoch"

unit_poll="$(poll 60 'systemctl --user is-active coppy.service | grep -qx active')" || {
    rec "- unit state: $(vm_ssh 'systemctl --user is-active coppy.service' || true)"
    rec "- unit journal: \`$(vm_ssh 'journalctl --user -u coppy.service -b --no-pager | tail -8' | tr '\n' '|')\`"
    fail "coppy.service not active within 60 s of the login"
}
unit_epoch="$(mono_to_epoch "$boot" "$(vm_ssh 'systemctl --user show coppy.service -p ActiveEnterTimestampMonotonic --value')")"
mark "coppy.service active (systemd)" "$unit_epoch"
rec "- User environment seen by the unit: \`$(vm_ssh 'systemctl --user show-environment | grep -E "^(WAYLAND_DISPLAY|XDG_CURRENT_DESKTOP)=" | tr "\n" " "')\`"

welcome="$(poll 90 "gdbus call --session --dest $TS_DEST --object-path $TS_OBJ --method $TS_IFACE.WindowApps | grep -q 'Welcome to Coppy'")" || fail "Welcome did not appear within 90 s"
mark "Welcome on screen (WindowApps)" "$welcome"
sleep 1
fetch_shot welcome "$ARCHIVE/$target-welcome.png" || rec "- Welcome screenshot failed: the test source's Screenshot did not answer"

bridge_line() { vm_ssh 'journalctl --user -t coppy $JS --no-pager -o cat | grep "bridge state:" | tail -1'; }
rec "- Bridge state when Welcome appeared: \`$(bridge_line)\`"
rec "- \`GetExtensionInfo\` in the new session: \`$(gnome_ext GetExtensionInfo "'$EXT_UUID'" 2>&1 | cut -c1-300)\`"

# Follow the banner the app shows: item 3 (Enable) or item 2 (log out once more, C-058).
for attempt in 1 2 3; do
    line="$(bridge_line)"
    case "$line" in
        *"Ok protocol"*) break ;;
        *"extension disabled"*)
            mark "Enable (EnableExtension, stands in for the button)" "$(vm_now)"
            gnome_ext EnableExtension "'$EXT_UUID'" >/dev/null
            ;;
        *"needs a logout"*)
            rec "- The app asked for a logout (item 2): \`$line\`"
            mark "logout 2 requested" "$(vm_now)"
            session="$(logout_and_wait)" || fail "no session after the second logout"
            poll 60 'systemctl --user is-active coppy.service | grep -qx active' >/dev/null || fail "unit not active after logout 2"
            ;;
        *) sleep 2 ;;
    esac
    ok="$(poll 25 'journalctl --user -t coppy $JS --no-pager -o cat | grep -q "bridge state: Ok"')" && break
done
ok="$(poll 10 'journalctl --user -t coppy $JS --no-pager -o cat | grep -q "bridge state: Ok"')" || fail "bridge never reached Ok: $(bridge_line)"
mark "bridge state: Ok (poll)" "$ok"
rec "- Bridge: \`$(bridge_line)\`"

echo "== paste target"
vm_ssh "$VM_SESSION_ENV : >~/e11-target.txt; setsid -f gnome-text-editor ~/e11-target.txt >/dev/null 2>&1 </dev/null"
editor="$(poll 60 "gdbus call --session --dest $TS_DEST --object-path $TS_OBJ --method $TS_IFACE.WindowApps | grep -q org.gnome.TextEditor")" || fail "the editor window did not appear"
mark "editor window listed" "$editor"
etitle="$(editor_title)"
[[ -n "$etitle" ]] || fail "the editor's title could not be read from WindowApps"

echo "== canary and decoy"
ts SetText "'text/plain;charset=utf-8'" "'$CANARY'" >/dev/null
sleep 0.8
ts SetText "'text/plain;charset=utf-8'" "'$DECOY'" >/dev/null
mark "canary then decoy copied" "$(vm_now)"
sleep 0.8
rec "- App log of the two captures: \`$(vm_ssh 'journalctl --user -t coppy $JS --no-pager -o cat | tail -4' | tr '\n' '|' | cut -c1-300)\`"

echo "== Alt+V"
ts FocusWindow "'$etitle'" >/dev/null
sleep 0.5
ts TriggerShortcut >/dev/null
mark "Alt+V (TriggerShortcut)" "$(vm_now)"
popup="$(poll 20 "gdbus call --session --dest $TS_DEST --object-path $TS_OBJ --method $TS_IFACE.WindowApps | grep -q 'coppy-popup|'")" || fail "the popup did not appear"
mark "popup mapped" "$popup"
sleep 0.6
vm_drive "tap Down" "sleep 150"
fetch_shot popup "$ARCHIVE/$target-popup.png" || true
vm_drive "combo Alt+Return"
mark "Alt+Return sent (row 2 = canary; Return alone only copies by default, §5.7)" "$(vm_now)"

# GNOME Text Editor does not save on its own, and a file is the only thing a script can read back from it:
# Ctrl+S after the paste settles (the key press itself is an observation aid, not part of the product).
sleep 1
vm_drive "combo Ctrl+s" "sleep 100"
pasted="$(poll 8 "grep -q $CANARY ~/e11-target.txt")" || fail "the canary never reached the editor's file"
rec "- Observation: 1 s after Alt+Return, Ctrl+S saves the editor's buffer; T1 is the first poll that finds the canary in the file (the Ctrl+S round trip, about 1.5 s, is inside T1 − T0)"
mark "T1 — paste observed (canary in the editor's file)" "$pasted"
T[t1]="$pasted"
clip="$(ts ReadClipboard "'text/plain;charset=utf-8'" | python3 -c 'import re,sys; print(bytes(int(x,16) for x in re.findall(r"0x([0-9a-f]+)", sys.stdin.read())).decode(errors="replace"))' 2>/dev/null || true)"
rec "- Clipboard read back after Return: \`$clip\` (was \`$DECOY\` before the paste)"
rec "- Editor file: \`$(vm_ssh 'cat ~/e11-target.txt')\`"
fetch_shot pasted "$ARCHIVE/$target-pasted.png" || true
[[ "$clip" == "$CANARY" ]] || rec "- NOTE: the clipboard read-back is not the canary"

echo "== lifecycle (after E11, not timed)"
rec ""
rec "## Lifecycle on the same VM"
rec ""
active() { vm_ssh 'systemctl --user is-active coppy.service' || true; }
state="$(active)"
rec "1. \`is-active coppy.service\` → \`$state\`"
check "the unit is not active after the login (got $state)" test "$state" = active
pid0="$(vm_ssh 'systemctl --user show -p MainPID --value coppy.service')"
read -r tk < <(vm_ssh "kill -9 $pid0; date +%s.%N")
back="$(poll 10 "[ \"\$(systemctl --user show -p MainPID --value coppy.service)\" != 0 ] && [ \"\$(systemctl --user show -p MainPID --value coppy.service)\" != $pid0 ] && systemctl --user is-active coppy.service | grep -qx active")" || back=""
pid1="$(vm_ssh 'systemctl --user show -p MainPID --value coppy.service')"
[[ -n "$back" && "$pid1" != "$pid0" && "$pid1" != 0 ]] || fail "the unit did not come back with a new PID after kill -9 (was $pid0, now $pid1)"
restart="$(awk -v a="$back" -v b="$tk" 'BEGIN{printf "%.2f", a - b}')"
rec "2. \`kill -9 $pid0\` → \`$(active)\` again with new PID $pid1 after $restart s (limit 2 s; a poll's own latency is included)"
check "the unit came back after $restart s, over the 2 s limit" awk -v t="$restart" 'BEGIN{exit !(t <= 2.0)}'
vm_ssh "$VM_SESSION_ENV gsettings set io.github.smlblr.Coppy launch-at-login false"
sleep 1.5
override="$(vm_ssh 'cat ~/.config/autostart/io.github.smlblr.Coppy-autostart.desktop 2>&1 | tr "\n" "|"')"
rec "3. \`launch-at-login false\` → \`$override\`"
check "launch-at-login false wrote no Hidden=true override marked X-Coppy-Managed=true" \
    bash -c '[[ "$1" == *"|Hidden=true|"* && "$1" == *"|X-Coppy-Managed=true|"* ]]' _ "|$override"
mgr0="$(vm_ssh 'pgrep -u tester -xo systemd')"
session="$(logout_and_wait)" || fail "no session after the lifecycle logout"
mgr1="$(vm_ssh 'pgrep -u tester -xo systemd')"
sleep 8
state="$(active)"
check "the unit runs after a login with launch-at-login off (got $state)" test "$state" = inactive
rec "4. After logout and login: \`is-active coppy.service\` → \`$state\` (expected \`inactive\`). The user manager's PID before/after the logout: $mgr0 / $mgr1 ($([[ "$mgr0" == "$mgr1" ]] && echo "the same manager survived: the driver's SSH logins keep it alive" || echo "a new manager, as for a person"))"
ts FocusWindow "'x'" >/dev/null 2>&1 || true
ts TriggerShortcut >/dev/null
sc="$(poll 20 "gdbus call --session --dest $TS_DEST --object-path $TS_OBJ --method $TS_IFACE.WindowApps | grep -q 'coppy-popup|'")" && sc_ok=yes || sc_ok=no
rec "5. \`TriggerShortcut\` with the app not running → popup mapped: **$sc_ok**; unit now \`$(active)\`"
check "the shortcut did not start the app and open the popup" test "$sc_ok" = yes
vm_drive "tap Escape" >/dev/null 2>&1 || true
vm_ssh "$VM_SESSION_ENV gsettings set io.github.smlblr.Coppy launch-at-login true"
sleep 1.5
autostart="$(vm_ssh 'ls ~/.config/autostart/ 2>&1 | tr "\n" " "')"
rec "6. \`launch-at-login true\` → autostart override: \`$autostart\`"
check "launch-at-login true left the override in place" bash -c '[[ "$1" != *io.github.smlblr.Coppy-autostart.desktop* ]]' _ "$autostart"

echo "== extras (MC rows)"
"$SCRIPT_DIR/extras.sh" "$target" >"$ARCHIVE/$target-extras.log" 2>&1 || rec "- extras.sh failed (see $target-extras.log)"
rec ""
rec "- The checks of MANUAL-CHECKS.md that the VM settled are in \`$target-extras.md\`."

echo "== purge"
rec ""
rec "## Purge"
rec ""
vm_ssh "dpkg-deb -c ~/coppy.deb | awk '{print \$6}' | sed 's|^\\./|/|' | grep -v '/\$' | sort >/var/tmp/package-files.list; sudo DEBIAN_FRONTEND=noninteractive apt-get purge -y coppy >/var/tmp/apt-purge.log 2>&1; echo purge exit \$?" >"$ARCHIVE/$target-purge-exit.txt"; cat "$ARCHIVE/$target-purge-exit.txt" | while read -r l; do rec "- $l"; done
grep -qx "purge exit 0" "$ARCHIVE/$target-purge-exit.txt" || fail "apt purge did not exit 0"
pkgfiles="$(vm_ssh 'wc -l </var/tmp/package-files.list')"
[[ "$pkgfiles" -gt 10 ]] || fail "the package's file list has only $pkgfiles lines: the purge check would prove nothing"
rec "- Files the package installs (from \`dpkg-deb -c\`): $pkgfiles"
vm_ssh "sudo find / -xdev -type f -not -path '/proc/*' -not -path '/sys/*' -not -path '/run/*' -not -path '/tmp/*' \
    -not -path '/var/cache/*' -not -path '/var/lib/apt/*' -not -path '/var/lib/dpkg/*' -not -path '/var/log/*' \
    -not -path '/home/*' -not -path '/var/tmp/*' 2>/dev/null | sort >/var/tmp/post.list; diff /var/tmp/pre.list /var/tmp/post.list" >"$ARCHIVE/$target-purge.diff" || true
vm_ssh 'test -s /var/tmp/post.list && comm -12 /var/tmp/package-files.list /var/tmp/post.list' >"$ARCHIVE/$target-purge-leftovers.txt" || true
left="$(wc -l <"$ARCHIVE/$target-purge-leftovers.txt")"
rec "- Files of the package still present after purge: **$left** (\`$target-purge-leftovers.txt\`)"
rec "- \`dpkg -S /usr/bin/coppy\` → \`$(vm_ssh 'dpkg -S /usr/bin/coppy 2>&1' | head -1)\`; \`dpkg -l coppy\` → \`$(vm_ssh 'dpkg -l coppy 2>&1 | tail -1')\`"
rec "- Lines in the before/after diff: $(wc -l <"$ARCHIVE/$target-purge.diff") (the Recommends and dependencies apt pulled in stay: purge removes the package, not what it brought; \`$target-purge.diff\`)"
rec "- Per-user data after purge (§16.5, a package cannot remove it): \`$(vm_ssh 'ls -d ~/.local/share/coppy ~/.config/autostart 2>&1 | tr "\n" " "')\`"
[[ "$left" == 0 ]] || fail "$left files of the package survived the purge"
finish 0
