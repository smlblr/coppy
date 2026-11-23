#!/usr/bin/env bash
# The upgrade-skew test (TASK-4.4.3, PROJECT-PLAN §11.3, §15 item 4) on the Ubuntu 26.04 test VM:
# package A (the real one) runs with its protocol-1 extension loaded; package B (`build.sh --skew`:
# the app speaks 2 and accepts {1, 2}, its extension reports 2) is installed over it without a logout;
# the app restarts (what a user's next login or a crash does). The old extension stays loaded, so the
# app sees N−1: the banner "Log out to finish the update" shows while capture keeps working. After a
# logout the new extension (2) loads and the banner is gone.
#   tests/install/skew.sh
# The VM is `scripts/vm/create.sh ubuntu-26.04 --test-source` with no Coppy package installed.
set -euo pipefail
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck source=lib.sh
source "$SCRIPT_DIR/lib.sh"

target=ubuntu-26.04
vm_target "$target"
vm_guard
source "$REPO_ROOT/scripts/local-env.sh"
ARCHIVE="${SKEW_ARCHIVE_DIR:-$COPPY_EVIDENCE_ROOT/$(date +%F)_TASK-4.4.3}"
mkdir -p "$ARCHIVE"
REC="$ARCHIVE/skew.md"
deb_a="$(ls "$REPO_ROOT"/target-packages/ubuntu-26.04/coppy_*.deb)"
deb_b="$(ls "$REPO_ROOT"/target-packages/ubuntu-26.04-skew/coppy_*+skew*.deb)"
CANARY="coppy-skew-canary-$RANDOM$RANDOM"
rec() { printf '%s\n' "$*" >>"$REC"; }
fail() { rec ""; rec "**FAILED: $***"; echo "skew: FAILED: $*" >&2; exit 1; }
S0="$(vm_now)"
bridge_lines() { vm_ssh "journalctl --user -t coppy --since @${S0%.*} --no-pager -o short-unix | grep 'bridge state:'"; }
last_bridge() { bridge_lines | tail -1; }
wait_bridge() { # <pattern>
    poll 40 "journalctl --user -t coppy --since @${S0%.*} --no-pager -o cat | grep 'bridge state:' | tail -1 | grep -q '$1'"
}
popup_text() { # <name>: opens the popup, screenshots it, reads it back with tesseract
    ts FocusWindow "'$(editor_title)'" >/dev/null 2>&1 || true
    ts TriggerShortcut >/dev/null
    poll 20 "gdbus call --session --dest $TS_DEST --object-path $TS_OBJ --method $TS_IFACE.WindowApps | grep -q 'coppy-popup|'" >/dev/null || fail "the popup did not appear"
    sleep 1.2
    fetch_shot "$1" "$ARCHIVE/$1.png"
    vm_ssh "tesseract ~/$1.png - 2>/dev/null" >"$ARCHIVE/$1.ocr.txt" || true
    vm_drive "tap Escape" >/dev/null 2>&1 || true
    sleep 0.5
}

: >"$REC"
rec "# Upgrade with protocol skew — $target — $(date -Iseconds)"
rec ""
rec "- A: \`$(basename "$deb_a")\` — B: \`$(basename "$deb_b")\` (\`dpkg-deb -f\` Version: \`$(dpkg-deb -f "$deb_b" Version)\`), built by \`build.sh ubuntu-26.04 --skew\`; B never leaves \`target-packages/\`."
rec "- GNOME: $(vm_ssh 'gnome-shell --version')"
vm_scp "$deb_a" vm:coppy-a.deb
vm_scp "$deb_b" vm:coppy-b.deb

echo "== A: install, log out, Enable"
vm_ssh 'sudo DEBIAN_FRONTEND=noninteractive apt-get install -y ./coppy-a.deb >/var/tmp/apt-a.log 2>&1' || fail "installing A failed"
vm_ssh "$VM_SESSION_ENV : >~/e11-target.txt; true"
session="$(logout_and_wait)" || fail "no session after the logout"
poll 60 'systemctl --user is-active coppy.service | grep -qx active' >/dev/null || fail "A's unit is not active after the login"
poll 90 "gdbus call --session --dest $TS_DEST --object-path $TS_OBJ --method $TS_IFACE.WindowApps | grep -q 'Welcome to Coppy'" >/dev/null || fail "Welcome did not appear"
if last_bridge | grep -q 'extension disabled'; then
    gnome_ext EnableExtension "'$EXT_UUID'" >/dev/null
fi
wait_bridge 'Ok protocol=1' >/dev/null || fail "A never reached Ok protocol=1: $(last_bridge)"
rec ""
rec "## (a) A running"
rec ""
rec "- \`$(last_bridge)\`"
rec "- Loaded extension: \`$(gnome_ext GetExtensionInfo "'$EXT_UUID'" | cut -c1-260)\`"
rec "- \`ProtocolVersion\` of the loaded extension: \`$(vm_ssh "$VM_SESSION_ENV gdbus call --session --dest io.github.smlblr.Coppy.GnomeBridge --object-path /io/github/smlblr/Coppy/GnomeBridge --method org.freedesktop.DBus.Properties.Get io.github.smlblr.Coppy.GnomeBridge1 ProtocolVersion")\`"
vm_ssh "$VM_SESSION_ENV setsid -f gnome-text-editor ~/e11-target.txt >/dev/null 2>&1 </dev/null"
poll 60 "gdbus call --session --dest $TS_DEST --object-path $TS_OBJ --method $TS_IFACE.WindowApps | grep -q org.gnome.TextEditor" >/dev/null || fail "the editor did not appear"
popup_text before-skew
rec "- Popup before the upgrade (OCR of \`before-skew.png\`): banner text present = **$(grep -q 'Log out to finish the update' "$ARCHIVE/before-skew.ocr.txt" && echo yes || echo no)**"
grep -qiE 'copy time|number of copies|search' "$ARCHIVE/before-skew.ocr.txt" || fail "the before-upgrade screenshot shows no popup text (OCR found none of its words): the banner check proves nothing"
! grep -q 'Log out to finish the update' "$ARCHIVE/before-skew.ocr.txt" || fail "the banner showed before the upgrade, with no skew: the during-skew check would pass for the wrong reason"

echo "== B over A, no logout"
vm_ssh 'sudo DEBIAN_FRONTEND=noninteractive apt-get install -y ./coppy-b.deb >/var/tmp/apt-b.log 2>&1' || fail "installing B over A failed"
rec ""
rec "## (b) B installed over A without a logout, app restarted"
rec ""
rec "- \`dpkg -l coppy\`: \`$(vm_ssh 'dpkg -l coppy | tail -1')\`; \`apt\` treated it as an upgrade: \`$(vm_ssh "grep -E '^(Preparing to unpack|Unpacking)' /var/tmp/apt-b.log | head -2 | tr '\n' '|'")\`"
rec "- On disk now: \`$(vm_ssh 'grep PROTOCOL_VERSION /usr/share/gnome-shell/extensions/coppy@smlblr.github.io/protocol.js | head -1')\` (the shell loaded A's file at login and keeps it: \`ProtocolVersion\` still $(vm_ssh "$VM_SESSION_ENV gdbus call --session --dest io.github.smlblr.Coppy.GnomeBridge --object-path /io/github/smlblr/Coppy/GnomeBridge --method org.freedesktop.DBus.Properties.Get io.github.smlblr.Coppy.GnomeBridge1 ProtocolVersion"))"
mark_n="$(bridge_lines | wc -l)"
vm_ssh 'systemctl --user restart coppy.service'
rec "- \`systemctl --user restart coppy.service\` stands in for \"the user's app restarted\" (a login or a crash)."
poll 40 "[ \$(journalctl --user -t coppy --since @${S0%.*} --no-pager -o cat | grep -c 'bridge state:') -gt $mark_n ]" >/dev/null || fail "no new bridge state after the restart"
rec "- New app (protocol 2) sees: \`$(last_bridge)\`"
last_bridge | grep -q 'Ok protocol=1' || fail "after B's restart the bridge is not the accepted N-1 (Ok protocol=1): $(last_bridge)"
sleep 2
popup_text during-skew
if grep -q 'Log out to finish the update' "$ARCHIVE/during-skew.ocr.txt"; then
    rec "- Popup during the skew (OCR of \`during-skew.png\`): banner **\"Log out to finish the update\"** on screen"
else
    rec "- Popup during the skew: banner text NOT found by OCR (\`during-skew.ocr.txt\`) — look at \`during-skew.png\`"
    banner_missing=1
fi

rec ""
rec "## (c) Capture during the skew"
rec ""
ts SetText "'text/plain;charset=utf-8'" "'$CANARY'" >/dev/null
sleep 1.5
got="$(vm_ssh "$VM_SESSION_ENV coppy get" 2>&1 || true)"
rec "- Canary copied while skewed; \`coppy get\` → \`$got\` (canary \`$CANARY\`): **$([[ "$got" == "$CANARY" ]] && echo stored || echo NOT stored)**"
[[ "$got" == "$CANARY" ]] || fail "the canary was not stored during the skew: capture stopped"

echo "== logout: the new extension loads"
session="$(logout_and_wait)" || fail "no session after the logout"
poll 60 'systemctl --user is-active coppy.service | grep -qx active' >/dev/null || fail "unit not active after the logout"
wait_bridge 'Ok protocol=2' >/dev/null || fail "no Ok protocol=2 after the logout: $(last_bridge)"
rec ""
rec "## (d) After a logout and back"
rec ""
rec "- \`$(last_bridge)\`"
rec "- \`ProtocolVersion\` of the loaded extension: $(vm_ssh "$VM_SESSION_ENV gdbus call --session --dest io.github.smlblr.Coppy.GnomeBridge --object-path /io/github/smlblr/Coppy/GnomeBridge --method org.freedesktop.DBus.Properties.Get io.github.smlblr.Coppy.GnomeBridge1 ProtocolVersion")"
vm_ssh "$VM_SESSION_ENV setsid -f gnome-text-editor ~/e11-target.txt >/dev/null 2>&1 </dev/null"
poll 60 "gdbus call --session --dest $TS_DEST --object-path $TS_OBJ --method $TS_IFACE.WindowApps | grep -q org.gnome.TextEditor" >/dev/null || fail "the editor did not appear"
popup_text after-logout
if grep -q 'Log out to finish the update' "$ARCHIVE/after-logout.ocr.txt"; then
    rec "- Popup after the logout: banner STILL on screen (\`after-logout.png\`)"
    fail "the banner survived the logout"
else
    grep -qiE 'copy time|number of copies|search|coppy-skew' "$ARCHIVE/after-logout.ocr.txt" || fail "the after-logout screenshot shows no popup text (OCR found none of its words): the banner check proves nothing"
    rec "- Popup after the logout (OCR of \`after-logout.png\`): the popup is readable (its own words found) and the banner is gone"
fi
rec "- \`coppy get\` after the logout → \`$(vm_ssh "$VM_SESSION_ENV coppy get" 2>&1 | cut -c1-80)\` (the history survived the upgrade)"

echo "== remove B"
vm_ssh 'sudo DEBIAN_FRONTEND=noninteractive apt-get purge -y coppy >/var/tmp/apt-purge-b.log 2>&1; dpkg -l coppy 2>&1 | tail -1' | while read -r l; do rec "- purge B: \`$l\`"; done
[[ -z "${banner_missing:-}" ]] || fail "the banner was not seen during the skew (see during-skew.png)"
echo "skew: record $REC"
