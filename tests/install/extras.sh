#!/usr/bin/env bash
# The checks of MANUAL-CHECKS.md that a test VM's real session can settle cheaply (TASK-4.4.2): MC-67
# steps 2, 4, 6, MC-68 (dock, Alt+Tab, the panel icon's clicks), MC-71's dialogs, MC-69's drag (GNOME 48).
# Called by e11.sh while the package is still installed; it records, it never fails the E11.
#   tests/install/extras.sh <target>
set -uo pipefail
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck source=lib.sh
source "$SCRIPT_DIR/lib.sh"
target="${1:-}"
vm_target "$target"
WORKSPACE="$(cd "$REPO_ROOT/../.." && pwd)"
ARCHIVE="${E11_ARCHIVE_DIR:-$WORKSPACE/verification-archive/$(date +%F)_TASK-4.4.2}"
REC="$ARCHIVE/$target-extras.md"
rec() { printf '%s\n' "$*" >>"$REC"; }
popup_open() { ts WindowApps | grep -q 'coppy-popup|'; }
wait_popup() { poll 20 "gdbus call --session --dest $TS_DEST --object-path $TS_OBJ --method $TS_IFACE.WindowApps | grep -q 'coppy-popup|'" >/dev/null; }
wait_no_popup() { poll 10 "! gdbus call --session --dest $TS_DEST --object-path $TS_OBJ --method $TS_IFACE.WindowApps | grep -q 'coppy-popup|'" >/dev/null; }
close_all() { vm_drive "tap Escape" "sleep 300" "tap Escape" >/dev/null 2>&1; sleep 0.5; }
shot() { fetch_shot "$1" "$ARCHIVE/$target-$1.png" 2>/dev/null || rec "- (screenshot $1 failed)"; }
active() { vm_ssh 'systemctl --user is-active coppy.service' || true; }

: >"$REC"
rec "# Extra checks on $target — $(date -Iseconds) — $(vm_ssh 'gnome-shell --version')"
rec ""
rec "## MC-67 steps 2, 4"
rec ""
rec "- Step 2, \`coppy\` while the unit runs: \`$(vm_ssh 'coppy 2>&1; echo "exit $?"' | tr '\n' ' ')\` (unit still \`$(active)\`)"
vm_ssh 'systemctl --user stop coppy.service'
vm_ssh "$VM_SESSION_ENV setsid -f coppy >/dev/null 2>&1 </dev/null"
poll 20 'gdbus call --session --dest org.freedesktop.DBus --object-path /org/freedesktop/DBus --method org.freedesktop.DBus.NameHasOwner io.github.smlblr.Coppy | grep -q true' >/dev/null
vm_ssh 'systemctl --user start coppy.service; echo "start exit $?"' | while read -r l; do rec "- Step 4, app started outside the unit (the app grid's way), then \`systemctl --user start coppy.service\`: $l"; done
sleep 1
rec "  - unit afterwards: \`$(active)\` (expected \`inactive\`, not \`failed\`); app still owns the name: \`$(vm_ssh "$VM_SESSION_ENV gdbus call --session --dest org.freedesktop.DBus --object-path /org/freedesktop/DBus --method org.freedesktop.DBus.NameHasOwner io.github.smlblr.Coppy")\`"
vm_ssh 'pkill -x coppy; sleep 1; systemctl --user stop coppy.service; systemctl --user start coppy.service'
poll 20 'systemctl --user is-active coppy.service | grep -qx active' >/dev/null
poll 20 'journalctl --user -t coppy -b --no-pager -o cat | grep "bridge state:" | tail -1 | grep -q "Ok protocol"' >/dev/null

rec ""
rec "## MC-68 — dock, Alt+Tab, the panel icon"
rec ""
ts TriggerShortcut >/dev/null
wait_popup || rec "- popup did not appear"
sleep 1
rec "- Popup open: \`WindowListed('coppy-popup')\` → \`$(ts WindowListed "'coppy-popup'" 2>&1 | tr -d '\n')\` (true = in the dock and the switcher, the accepted degradation of C-067 on 46/48; false on 50)"
shot dock-popup-open
vm_drive "down Alt" "sleep 200" "tap Tab" "sleep 700" >/dev/null 2>&1
shot alttab
vm_drive "up Alt" "sleep 300" >/dev/null 2>&1
close_all
wait_no_popup && rec "- After Escape the popup window is gone from \`WindowApps\`"
rec "- \`PanelState\`: \`$(ts PanelState | cut -c1-400)\`"
ts PanelClick 1 >/dev/null
wait_popup && rec "- Left click on the panel icon → the popup opened" || rec "- Left click on the panel icon → NO popup"
shot panel-left
close_all
before="$(ts PanelState | tr -d '\n')"
ts PanelClick 2 >/dev/null
sleep 0.5
after="$(ts PanelState | tr -d '\n')"
rec "- Middle click: icon before \`$(grep -o 'icon=[^ ]*' <<<"$before")\`, after \`$(grep -o 'icon=[^ ]*' <<<"$after")\`; menu open after: \`$(grep -o 'open=[a-z]*' <<<"$after")\` (a middle click never opens the menu)"
ts PanelClick 2 >/dev/null
sleep 0.5
rec "- Middle click again restores: \`$(ts PanelState | grep -o 'icon=[^ ]*')\`"
ts PanelClick 3 >/dev/null
sleep 0.5
rec "- Right click: \`$(ts PanelState | grep -o 'open=[a-z]* ; items=[^;]*')\`"
shot panel-right
close_all
ts PanelState >/dev/null

rec ""
rec "## MC-71 — Preferences and Edit item on this target"
rec ""
ts PanelClick 3 >/dev/null
sleep 0.5
ts PanelMenuActivate 3 >/dev/null
sleep 2
rec "- Preferences from the panel menu: \`$(ts WindowApps | grep -o '[^\\]*|io.github.smlblr.Coppy|' | tr '\n' ' ')\`"
shot preferences
close_all
ts FocusWindow "'$(editor_title)'" >/dev/null 2>&1
ts TriggerShortcut >/dev/null
wait_popup
sleep 1
vm_drive "combo Alt+e" "sleep 1200" >/dev/null 2>&1
rec "- Edit item (Alt+E on a row): windows \`$(ts WindowApps | tr -d '\n' | cut -c1-300)\`"
shot edit-item
close_all

rec ""
rec "## MC-67 step 6 — Launch at login on, across a logout"
rec ""
vm_ssh "$VM_SESSION_ENV gsettings set io.github.smlblr.Coppy launch-at-login true"
sleep 1
logout_and_wait >/dev/null
poll 60 'systemctl --user is-active coppy.service | grep -qx active' >/dev/null
rec "- After the logout: unit \`$(active)\`; the journal's start lines: \`$(vm_ssh "journalctl --user -b --no-pager | grep -E 'Coppy|coppy\.service|autostart' | grep -E 'Starting|Started|Finished' | tail -3 | cut -d' ' -f4-" | tr '\n' '|' | cut -c1-400)\`"

if [[ "$target" == debian-13 ]]; then
    rec ""
    rec "## MC-69 — drag on GNOME 48"
    rec ""
    vm_ssh "$VM_SESSION_ENV : "
    ts TriggerShortcut >/dev/null
    wait_popup
    sleep 1
    rec "- Layout before: \`$(ts Layout | cut -c1-300)\`"
    rec "- \`DragPopup(200, 100)\`: \`$(ts DragPopup 200 100 2>&1 | cut -c1-300)\`"
    sleep 1
    rec "- Layout after: \`$(ts Layout | cut -c1-300)\`; shell alive: \`$(vm_ssh 'pgrep -c gnome-shell')\` process(es)"
    shot dragged
    close_all
fi
echo "extras $target: $REC"
