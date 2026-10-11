#!/usr/bin/env bash
# Integration check for the GNOME Shell bridge extension inside the isolated headless shell (TASK-0.2.4).
# Asserts GnomeBridge1.ProtocolVersion == 1, ShellVersion matches gnome-shell --version, and no
# unimplemented methods or signals are exported on the live D-Bus object.
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"

"$SCRIPT_DIR/headless-shell.sh" -- bash -c '
set -euo pipefail

DEST="io.github.smlblr.Linuxxy.GnomeBridge"
OBJ_PATH="/io/github/smlblr/Linuxxy/GnomeBridge"
IFACE="io.github.smlblr.Linuxxy.GnomeBridge1"

proto="$(gdbus call --session \
    --dest "$DEST" \
    --object-path "$OBJ_PATH" \
    --method org.freedesktop.DBus.Properties.Get \
    "$IFACE" ProtocolVersion)"
if [[ "$proto" != "(<uint32 1>,)" ]]; then
    echo "unexpected ProtocolVersion: $proto" >&2
    exit 1
fi

expected_shell="$(gnome-shell --version | awk "{print \$3}")"
shell_ver="$(gdbus call --session \
    --dest "$DEST" \
    --object-path "$OBJ_PATH" \
    --method org.freedesktop.DBus.Properties.Get \
    "$IFACE" ShellVersion)"
if [[ "$shell_ver" != "(<'\''${expected_shell}'\''>,)" ]]; then
    echo "unexpected ShellVersion: $shell_ver (expected (<'\''${expected_shell}'\''>,))" >&2
    exit 1
fi

xml="$(gdbus introspect --session \
    --dest "$DEST" \
    --object-path "$OBJ_PATH" \
    --xml)"

gjs -c '\''
const Gio = imports.gi.Gio;
const System = imports.system;
const node = Gio.DBusNodeInfo.new_for_xml(ARGV[0]);
const iface = node.lookup_interface("io.github.smlblr.Linuxxy.GnomeBridge1");
if (!iface) {
    printerr("Interface io.github.smlblr.Linuxxy.GnomeBridge1 missing from introspection");
    System.exit(1);
}
if (iface.methods.length !== 0 || iface.signals.length !== 0) {
    printerr(`Expected 0 methods and 0 signals, got ${iface.methods.length} methods and ${iface.signals.length} signals`);
    System.exit(1);
}
print("GnomeBridge1 ok: ProtocolVersion=1, ShellVersion verified, 0 methods, 0 signals");
'\'' "$xml"
'
