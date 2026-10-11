import Gio from 'gi://Gio';

import {
    APP_BUS_NAME,
    BUS_NAME,
    INTERFACE_NAME,
    INTERFACE_XML,
    OBJECT_PATH,
    PROTOCOL_VERSION,
    shellVersion,
} from '../linuxxy@smlblr.github.io/protocol.js';

function assert(condition, message) {
    if (!condition)
        throw new Error(message);
}

function assertEq(actual, expected, label) {
    if (actual !== expected)
        throw new Error(`${label}: expected ${JSON.stringify(expected)}, got ${JSON.stringify(actual)}`);
}

function assertThrows(fn, label) {
    let threw = false;
    try {
        fn();
    } catch (_err) {
        threw = true;
    }
    if (!threw)
        throw new Error(`${label}: expected function to throw`);
}

export default [
    {
        name: 'protocol constants match PROJECT-PLAN §2.4',
        fn() {
            assertEq(PROTOCOL_VERSION, 1, 'PROTOCOL_VERSION');
            assertEq(APP_BUS_NAME, 'io.github.smlblr.Linuxxy', 'APP_BUS_NAME');
            assertEq(BUS_NAME, 'io.github.smlblr.Linuxxy.GnomeBridge', 'BUS_NAME');
            assertEq(OBJECT_PATH, '/io/github/smlblr/Linuxxy/GnomeBridge', 'OBJECT_PATH');
            assertEq(INTERFACE_NAME, 'io.github.smlblr.Linuxxy.GnomeBridge1', 'INTERFACE_NAME');
        },
    },
    {
        name: 'INTERFACE_XML exports only ProtocolVersion and ShellVersion properties',
        fn() {
            const node = Gio.DBusNodeInfo.new_for_xml(INTERFACE_XML);
            assertEq(node.interfaces.length, 1, 'interface count');
            const iface = node.lookup_interface(INTERFACE_NAME);
            assert(iface !== null, 'interface GnomeBridge1 not found');
            assertEq(iface.methods.length, 0, 'methods count');
            assertEq(iface.signals.length, 0, 'signals count');
            assertEq(iface.properties.length, 2, 'properties count');

            const protoProp = iface.lookup_property('ProtocolVersion');
            assert(protoProp !== null, 'ProtocolVersion property missing');
            assertEq(protoProp.signature, 'u', 'ProtocolVersion signature');
            assertEq(protoProp.flags, Gio.DBusPropertyInfoFlags.READABLE, 'ProtocolVersion flags');

            const shellProp = iface.lookup_property('ShellVersion');
            assert(shellProp !== null, 'ShellVersion property missing');
            assertEq(shellProp.signature, 's', 'ShellVersion signature');
            assertEq(shellProp.flags, Gio.DBusPropertyInfoFlags.READABLE, 'ShellVersion flags');
        },
    },
    {
        name: 'shellVersion accepts release and pre-release versions and rejects malformed input',
        fn() {
            assertEq(shellVersion('50.1'), '50.1', 'release version');
            assertEq(shellVersion('50.beta'), '50.beta', 'beta version');
            assertThrows(() => shellVersion(''), 'empty string');
            assertThrows(() => shellVersion('50'), 'missing minor');
            assertThrows(() => shellVersion(null), 'null value');
        },
    },
];
