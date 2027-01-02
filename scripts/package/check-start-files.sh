#!/usr/bin/env bash
# The three start files of a package tree (`dpkg-deb -x` output, or a directory laid out the same way):
#   check-start-files.sh <root> <target>
# systemd's own verifier runs in the target's build image, so the unit is checked against the systemd it
# will run under (TASK-5.1.1); desktop-file-validate on the host. TASK-4.2.1, ADR-023, C-060.
set -euo pipefail

root="${1:-}"
target="${2:-}"
case "$target" in
    ubuntu-24.04 | debian-13 | ubuntu-26.04) ;;
    *) echo "usage: check-start-files.sh <package root> ubuntu-24.04 | debian-13 | ubuntu-26.04" >&2; exit 2 ;;
esac
[[ -d "$root" ]] || { echo "usage: check-start-files.sh <package root> <target>" >&2; exit 2; }
root="$(realpath "$root")"
case "$root" in *:*) echo "check-start-files.sh: the path must not hold ':' (docker -v)" >&2; exit 2 ;; esac
unit="$root/usr/lib/systemd/user/coppy.service"
service="$root/usr/share/dbus-1/services/io.github.smlblr.Coppy.service"
autostart="$root/etc/xdg/autostart/io.github.smlblr.Coppy-autostart.desktop"
failed=0
fail() { echo "FAIL: $*" >&2; failed=1; }

for file in "$unit" "$service" "$autostart"; do [[ -f "$file" ]] || { fail "missing ${file#"$root"}"; exit 1; }; done

# The unit is only ever started, never enabled, and runs the packaged binary.
if grep -qi '^\[Install\]' "$unit"; then fail "coppy.service has an [Install] section (ADR-023)"; fi
grep -qxF 'ExecStart=/usr/bin/coppy' "$unit" || fail "coppy.service: ExecStart is not /usr/bin/coppy"
grep -qxF 'Type=dbus' "$unit" || fail "coppy.service: Type is not dbus"
grep -qxF 'BusName=io.github.smlblr.Coppy' "$unit" || fail "coppy.service: BusName is not io.github.smlblr.Coppy"
grep -qxF 'Exec=/usr/bin/coppy' "$service" || fail "the D-Bus service file's Exec is not /usr/bin/coppy"
grep -qxF 'SystemdService=coppy.service' "$service" || fail "the D-Bus service file does not name coppy.service"
# KWin offers fake input to the program an absolute Exec= names; a bare name is not looked up (C-113).
entry="$root/usr/share/applications/io.github.smlblr.Coppy.desktop"
grep -qxF 'Exec=/usr/bin/coppy' "$entry" || fail "the desktop entry's Exec is not /usr/bin/coppy"
grep -qxF 'X-KDE-Wayland-Interfaces=org_kde_kwin_fake_input,org_kde_kwin_keystate' "$entry" || fail "the desktop entry does not ask KWin for fake input"
grep -qxF 'Exec=systemctl --user start coppy.service' "$autostart" || fail "the autostart entry does not start the unit"
if grep -Eqi '^(Hidden[[:space:]]*=[[:space:]]*true|X-GNOME-Autostart-enabled[[:space:]]*=[[:space:]]*false)[[:space:]]*$' "$autostart"; then
    fail "the packaged autostart entry is hidden or disabled"
fi

desktop-file-validate "$autostart" || fail "desktop-file-validate"

image="coppy-build:$target"
docker image inspect "$image" >/dev/null 2>&1 || { fail "no $image: run scripts/package/build.sh $target first"; exit 1; }
# `--user` mode needs a runtime dir; the stub makes ExecStart resolvable, so a wrong path still fails.
docker run --rm --user root --cap-drop=ALL --security-opt=no-new-privileges --entrypoint bash \
    -v "$unit:/unit/coppy.service:ro" "$image" -c '
        set -e
        printf "#!/bin/sh\n" >/usr/bin/coppy; chmod 755 /usr/bin/coppy
        mkdir -m 700 /tmp/rt; export XDG_RUNTIME_DIR=/tmp/rt
        echo "systemd-analyze in '"$image"': $(systemd-analyze --version | head -n 1)"
        systemd-analyze --user verify /unit/coppy.service
        sed "s#/usr/bin/coppy#/usr/bin/absent#" /unit/coppy.service >/tmp/probe.service
        probe="$(systemd-analyze --user verify /tmp/probe.service 2>&1)" && { echo "positive control: a missing ExecStart passed" >&2; exit 3; }
        grep -q absent <<<"$probe" || { echo "positive control failed for another reason: $probe" >&2; exit 3; }
    ' || fail "systemd-analyze --user verify"

if [[ $failed -eq 0 ]]; then echo "check-start-files.sh: OK"; else echo "check-start-files.sh: FAILED" >&2; fi
exit $failed
