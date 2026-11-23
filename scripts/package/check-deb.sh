#!/usr/bin/env bash
# What a package holds, and that it installs and purges cleanly (TASK-4.1.4):
#   scripts/package/check-deb.sh <target> <deb>
# Contents come from the archive itself and must equal packaging/files.list; the install and purge run in a
# fresh container of the target's plain base image (needs the distribution's mirrors for apt).
set -euo pipefail

target="${1:-}"
deb="${2:-}"
case "$target" in
    ubuntu-24.04) base=ubuntu:24.04 ;;
    debian-13) base=debian:13 ;;
    ubuntu-26.04) base=ubuntu:26.04 ;;
    *) echo "usage: check-deb.sh ubuntu-24.04 | debian-13 | ubuntu-26.04 <package.deb>" >&2; exit 2 ;;
esac
[[ -f "$deb" ]] || { echo "check-deb.sh: no package at $deb" >&2; exit 2; }
deb="$(realpath "$deb")"
REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
# `docker -v` splits its value at ':'; a newline would split FORBIDDEN below (TASK-4.1.4-R1).
case "$REPO_ROOT" in *:* | *$'\n'*) echo "check-deb.sh: the checkout path must not hold ':' or a newline" >&2; exit 2 ;; esac
# shellcheck source=lib.sh
source "$REPO_ROOT/scripts/package/lib.sh"
failed=0
fail() { echo "FAIL: $*" >&2; failed=1; }

tmp="$(mktemp -d -t coppy-check-deb.XXXXXX)"
trap 'rm -rf -- "$tmp"' EXIT

echo "== control fields"
version_tag="${target//-/}"
[[ "$(dpkg-deb -f "$deb" Package)" == coppy ]] || fail "Package is not coppy"
workspace_version="$(sed -n 's/^version = "\(.*\)"/\1/p' "$REPO_ROOT/Cargo.toml" | head -n 1)"
[[ "$(dpkg-deb -f "$deb" Version)" == "$workspace_version~$version_tag" ]] || fail "Version $(dpkg-deb -f "$deb" Version) is not $workspace_version~$version_tag"
head -n 1 "$REPO_ROOT/packaging/changelog" | grep -qF "($workspace_version)" || fail "packaging/changelog's first entry is not $workspace_version"
[[ "$(dpkg-deb -f "$deb" Architecture)" == amd64 ]] || fail "Architecture is not amd64"
dpkg-deb -f "$deb" Recommends | grep -qw tesseract-ocr || fail "Recommends does not name tesseract-ocr"
if dpkg-deb -f "$deb" Depends | grep -q gnome-shell; then fail "Depends names gnome-shell (KDE installs the same package)"; fi
dpkg-deb -e "$deb" "$tmp/control"
for script in preinst postinst prerm postrm config; do
    [[ ! -e "$tmp/control/$script" ]] || fail "the package carries a maintainer script: $script (ADR-023)"
done
dpkg-deb -f "$deb" Package Version Architecture Depends Recommends

echo "== contents"
dpkg-deb -c "$deb" >"$tmp/listing.txt"
# type+mode, owner/group, path; directories are not part of the allow-list.
awk '$1 !~ /^d/ {print $6}' "$tmp/listing.txt" | sed 's#^\./#/#' | sort >"$tmp/files.txt"
sort "$REPO_ROOT/packaging/files.list" >"$tmp/allowed.txt"
if ! diff "$tmp/allowed.txt" "$tmp/files.txt" >"$tmp/diff.txt"; then
    fail "the package's files differ from packaging/files.list (< only in the list, > only in the package):"
    cat "$tmp/diff.txt" >&2
fi
awk '$2 != "0/0" {print "owner "$2": "$6}' "$tmp/listing.txt" | while read -r line; do echo "FAIL: $line" >&2; done
[[ -z "$(awk '$2 != "0/0"' "$tmp/listing.txt")" ]] || failed=1
# A setuid, setgid or sticky bit, or any world-writable mode, on a file or a directory.
if awk '{m=$1; if (substr(m,4,1) ~ /[sS]/ || substr(m,7,1) ~ /[sS]/ || substr(m,10,1) ~ /[tT]/ || substr(m,9,1) == "w") print}' "$tmp/listing.txt" | grep .; then
    fail "a setuid, setgid, sticky or world-writable entry"
fi
if grep -E ' \./(usr/local|home|root|tmp|var)/' "$tmp/listing.txt"; then fail "a path under /usr/local, /home, /root, /tmp or /var"; fi
if grep -E 'examples|coppy-fixture|read_history|serve_app1|coppy-test-source|tests/' "$tmp/files.txt"; then
    fail "a test or example file is in the package"
fi
echo "$(wc -l <"$tmp/files.txt") files, $(wc -l <"$tmp/allowed.txt") allowed"

forbidden="$(printf '%s\n' /src/crates/ /src/gnome-extension/ /src/po/ /src/scripts/ /src/Cargo /target/release/ /target/debug/ "$REPO_ROOT")"
echo "== start files (the unit, the D-Bus service file, the autostart entry)"
mkdir "$tmp/root"
dpkg-deb -x "$deb" "$tmp/root"
"$REPO_ROOT/scripts/package/check-start-files.sh" "$tmp/root" "$target" | tee "$tmp/start-files.log" || fail "the start files"
grep -q "^systemd-analyze in coppy-build:$target: " "$tmp/start-files.log" || fail "the unit was not verified in $target's own image"
grep -qxF /etc/xdg/autostart/io.github.smlblr.Coppy-autostart.desktop "$tmp/control/conffiles" || fail "the autostart entry is not a conffile"
[[ "$(wc -l <"$tmp/control/conffiles")" -eq 1 ]] || fail "conffiles lists more than the autostart entry"

echo "== clean install and purge in a plain $base container"
nice -n 10 docker run --rm \
    -v "$deb:/pkg/coppy.deb:ro" -v "$tmp/files.txt:/pkg/files.txt:ro" -v "$REPO_ROOT:/repo:ro" \
    -e "FORBIDDEN=$forbidden" \
    "$base" /repo/scripts/package/check-install.sh || fail "the install and purge run"

if [[ $failed -eq 0 ]]; then echo "check-deb.sh: $target OK"; else echo "check-deb.sh: $target FAILED" >&2; fi
exit $failed
