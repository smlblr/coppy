#!/usr/bin/env bash
# Runs as root inside a PLAIN base image of the target (never the build image, whose -dev packages
# would hide a missing runtime dependency): installs the package, checks what an install must
# give, purges, and checks nothing is left (TASK-4.1.4). Started by check-deb.sh with
#   /pkg/coppy.deb   the package          /pkg/files.txt   its file list, one absolute path per line
#   /repo            the repository, read-only        FORBIDDEN   build-tree prefixes the binary must not name, one per line
set -uo pipefail
export DEBIAN_FRONTEND=noninteractive
failed=0
fail() { echo "FAIL: $*" >&2; failed=1; }
step() { echo "== $*"; }

snapshot() { find / -xdev \( -type f -o -type d -o -type l \) -not -path '/proc/*' -not -path '/sys/*' -not -path '/var/cache/apt/*' \
    -not -path '/var/lib/apt/*' -not -path '/var/lib/dpkg/*' -not -path '/var/log/*' -not -path '/tmp/*' | sort; }

# Container images drop locales and docs at install (dpkg path-exclude); a real machine does not.
rm -f /etc/dpkg/dpkg.cfg.d/excludes
step "apt-get update"
apt-get update -qq >/dev/null || { echo "FAIL: apt-get update (no network?)" >&2; exit 1; }
# gsettings and strings are tools of this check, not dependencies of the package.
apt-get install -y -qq --no-install-recommends libglib2.0-bin binutils >/dev/null || { echo "FAIL: check tools" >&2; exit 1; }
snapshot >/tmp/before.txt
command -v gsettings >/dev/null || { echo "FAIL: gsettings is not installed in the base image" >&2; exit 1; }

step "apt install ./coppy.deb (--no-install-recommends: tesseract-ocr is a Recommends)"
cp /pkg/coppy.deb /tmp/coppy.deb && chmod 644 /tmp/coppy.deb
start=$(date +%s%N)
apt-get install -y --no-install-recommends /tmp/coppy.deb 2>&1 | tee /tmp/apt-install.log | grep -E "^(Setting up coppy|Processing triggers|E:|Unpacking coppy)"
status=${PIPESTATUS[0]}
echo "install: exit $status in $((($(date +%s%N) - start) / 1000000)) ms"
[[ $status -eq 0 ]] || { echo "FAIL: apt install exited $status" >&2; exit 1; }
echo "triggers fired: $(grep -oE 'Processing triggers for [^ ]+' /tmp/apt-install.log | sed 's/Processing triggers for //' | sort -u | tr '\n' ' ')"

step "installed files are where the package says"
while read -r path; do [[ -e "$path" ]] || fail "missing after install: $path"; done </pkg/files.txt

step "coppy --help"
coppy --help >/tmp/help.out 2>&1 || fail "coppy --help exited $?"
grep -qi "usage" /tmp/help.out || fail "coppy --help prints no usage: $(head -3 /tmp/help.out)"

step "the app's schema, the extension's compiled schema, 42 catalogues"
keys=$(gsettings list-keys io.github.smlblr.Coppy 2>&1 | wc -l)
[[ "$keys" -gt 10 ]] || fail "gsettings list-keys io.github.smlblr.Coppy lists $keys keys (the schema trigger did not run?)"
echo "keys: $keys"
test -f /usr/share/gnome-shell/extensions/coppy@smlblr.github.io/schemas/gschemas.compiled || fail "the extension's gschemas.compiled is missing"
mo=$(ls /usr/share/locale/*/LC_MESSAGES/coppy.mo | wc -l)
[[ "$mo" -eq 42 ]] || fail "$mo catalogues, expected 42"

step "no build-tree path in the installed binary"
# A positive control: the script must fail on a file that names a forbidden prefix.
echo "/src/crates/probe" >/tmp/probe.bin
if /repo/scripts/release-paths.sh /tmp/probe.bin /src/crates/ >/dev/null 2>&1; then fail "release-paths.sh passed a file that names /src/crates/"; fi
# Into a file first: `grep -q` closing the pipe early makes `strings` fail under pipefail.
strings -a /usr/bin/coppy >/tmp/binary-strings.txt
grep -qF /usr/share/icons/hicolor/symbolic/apps /tmp/binary-strings.txt || fail "the binary does not name the installed icon directory"
# One prefix per line: a checkout path may hold a space. A fragment of such a path (after its last
# space) must not fail the scan: split on the space, it would.
mapfile -t forbidden <<<"$FORBIDDEN"
for prefix in "${forbidden[@]}"; do
    if [[ "$prefix" == *" "* ]]; then
        echo "${prefix##* }" >/tmp/fragment.bin
        /repo/scripts/release-paths.sh /tmp/fragment.bin "${forbidden[@]}" >/dev/null 2>&1 || fail "release-paths.sh split a forbidden path at its space"
    fi
done
/repo/scripts/release-paths.sh /usr/bin/coppy "${forbidden[@]}" || fail "release-paths.sh"

step "icon cache"
if command -v gtk-update-icon-cache >/dev/null; then
    cache=/usr/share/icons/hicolor/icon-theme.cache
    if [[ -f $cache && $cache -nt /usr/share/icons/hicolor/symbolic/apps/io.github.smlblr.Coppy-panel-symbolic.svg ]]; then
        echo "icon-theme.cache is newer than the icons"
    else
        fail "gtk-update-icon-cache is installed but $cache is missing or older than the icons"
    fi
else
    fail "gtk-update-icon-cache is not installed: the icon-cache trigger was not exercised"
fi

step "apt purge coppy"
apt-get purge -y -qq coppy 2>&1 | grep -E "^(Removing|Processing triggers|E:)"
[[ ${PIPESTATUS[0]} -eq 0 ]] || fail "apt purge failed"
while read -r path; do [[ -e "$path" ]] && fail "left after purge: $path"; done </pkg/files.txt
# "No such schema" is gsettings' own answer; any other failure means the check cannot tell.
gone=$(gsettings list-keys io.github.smlblr.Coppy 2>&1) && fail "gsettings still knows the Coppy schema after purge"
grep -q "No such schema" <<<"$gone" || fail "gsettings answered something else after purge: $gone"
left=$(gsettings list-schemas 2>/dev/null | grep -c Coppy)
[[ "$left" -eq 0 ]] || fail "gsettings still lists $left Coppy schema(s) after purge"
echo "gsettings list-schemas | grep -c Coppy: $left"
apt-get autoremove --purge -y -qq >/dev/null 2>&1
snapshot >/tmp/after.txt
ours=$(comm -13 /tmp/before.txt /tmp/after.txt | grep -ic coppy)
[[ "$ours" -eq 0 ]] || fail "$ours Coppy file(s) differ after install and purge"
echo "files that differ after purge and autoremove: $(comm -13 /tmp/before.txt /tmp/after.txt | wc -l) (none of them Coppy's: $ours)"
exit $failed
