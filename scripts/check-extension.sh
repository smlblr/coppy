#!/usr/bin/env bash
# Integration check for the GNOME Shell bridge extension inside the isolated headless shell (TASK-0.2.4, TASK-1.3.1, TASK-2.2.1, TASK-2.2.2).
# Asserts live members: ProtocolVersion, ShellVersion, SelectionChanged, ReadSelection, ShortcutActivated, PresentPopup, PopupMoved, ReturnFocusAndPaste, TargetIsTerminal, SlidePopup, FocusTarget, WriteSelection, SetPanelIcon, PanelIconActivated, PanelMenuActivated, WorkAreas (exactly sixteen: M2's ten, the two M3 methods, the panel button's three, WorkAreas of TASK-5.1.1).
set -euo pipefail
source "$(dirname "$(realpath "${BASH_SOURCE[0]}")")/target-exec.sh"; coppy_desktop_gate gnome-only "the GNOME Shell extension"; coppy_reexec_in_target "$(realpath "$0")" "$@"

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"

"$SCRIPT_DIR/headless-shell.sh" -- bash -c '
set -euo pipefail

DEST="io.github.smlblr.Coppy.GnomeBridge"
OBJ_PATH="/io/github/smlblr/Coppy/GnomeBridge"
IFACE="io.github.smlblr.Coppy.GnomeBridge1"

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

# The getter itself, not only its introspection: a throw there leaves the app on monitor rectangles.
areas="$(gdbus call --session --dest "$DEST" --object-path "$OBJ_PATH" \
    --method org.freedesktop.DBus.Properties.Get "$IFACE" WorkAreas)"
if ! grep -Eq "^\(<\[\(-?[0-9]+, -?[0-9]+, [1-9][0-9]*, [1-9][0-9]*\)" <<<"$areas"; then
    echo "unexpected WorkAreas: $areas (expected at least one rectangle with a size)" >&2
    exit 1
fi
echo "WorkAreas ok: $areas"

xml="$(gdbus introspect --session \
    --dest "$DEST" \
    --object-path "$OBJ_PATH" \
    --xml)"

gjs -c '\''
const Gio = imports.gi.Gio;
const System = imports.system;
const node = Gio.DBusNodeInfo.new_for_xml(ARGV[0]);
const iface = node.lookup_interface("io.github.smlblr.Coppy.GnomeBridge1");
if (!iface) {
    printerr("Interface io.github.smlblr.Coppy.GnomeBridge1 missing from introspection");
    System.exit(1);
}
if (iface.properties.length !== 3 || iface.methods.length !== 8 || iface.signals.length !== 5) {
    printerr(`Expected 3 properties, 8 methods and 5 signals, got ${iface.properties.length} props, ${iface.methods.length} methods, ${iface.signals.length} signals`);
    System.exit(1);
}
const propNames = iface.properties.map(p => p.name);
const signalNames = iface.signals.map(s => s.name);
const methodNames = iface.methods.map(m => m.name);
for (const name of ["ProtocolVersion", "ShellVersion", "WorkAreas"]) {
    if (!propNames.includes(name)) { printerr(`Missing property ${name}`); System.exit(1); }
}
for (const name of ["SelectionChanged", "ShortcutActivated", "PopupMoved", "PanelIconActivated", "PanelMenuActivated"]) {
    if (!signalNames.includes(name)) { printerr(`Missing signal ${name}`); System.exit(1); }
}
for (const name of ["ReadSelection", "PresentPopup", "ReturnFocusAndPaste", "TargetIsTerminal", "SlidePopup", "FocusTarget", "WriteSelection", "SetPanelIcon"]) {
    if (!methodNames.includes(name)) { printerr(`Missing method ${name}`); System.exit(1); }
}
print("GnomeBridge1 ok: ProtocolVersion=1, ShellVersion, SelectionChanged, ReadSelection, ShortcutActivated, PresentPopup, PopupMoved, ReturnFocusAndPaste, TargetIsTerminal, SlidePopup, FocusTarget, WriteSelection, SetPanelIcon, PanelIconActivated, PanelMenuActivated, WorkAreas verified (exactly sixteen members)");
'\'' "$xml"

# Screen lock disables and re-enables the extension; disable() must release the name and object.
has_owner() {
    gdbus call --session --dest org.freedesktop.DBus --object-path /org/freedesktop/DBus \
        --method org.freedesktop.DBus.NameHasOwner "$DEST"
}
gnome-extensions disable coppy@smlblr.github.io
for _ in $(seq 1 50); do [[ "$(has_owner)" == "(false,)" ]] && break; sleep 0.1; done
if [[ "$(has_owner)" != "(false,)" ]]; then
    echo "GnomeBridge name still owned after disable" >&2
    exit 1
fi
gnome-extensions enable coppy@smlblr.github.io
for _ in $(seq 1 50); do [[ "$(has_owner)" == "(true,)" ]] && break; sleep 0.1; done
proto="$(gdbus call --session --dest "$DEST" --object-path "$OBJ_PATH" \
    --method org.freedesktop.DBus.Properties.Get "$IFACE" ProtocolVersion)"
if [[ "$proto" != "(<uint32 1>,)" ]]; then
    echo "unexpected ProtocolVersion after re-enable: $proto" >&2
    exit 1
fi
echo "GnomeBridge1 ok after disable/enable"
'
