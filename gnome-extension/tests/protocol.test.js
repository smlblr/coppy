import Gio from 'gi://Gio';

import {
    ACCESS_DENIED_ERROR,
    APP_BUS_NAME,
    BUS_NAME,
    INTERFACE_NAME,
    INTERFACE_XML,
    LINUXXY_MARKER,
    OBJECT_PATH,
    PROTOCOL_VERSION,
    STALE_ERROR,
    SerialCounter,
    callerAllowed,
    fromLinuxxy,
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
        name: 'protocol constants match PROJECT-PLAN §2.4 and TASK-1.3.1',
        fn() {
            assertEq(PROTOCOL_VERSION, 1, 'PROTOCOL_VERSION');
            assertEq(APP_BUS_NAME, 'io.github.smlblr.Linuxxy', 'APP_BUS_NAME');
            assertEq(BUS_NAME, 'io.github.smlblr.Linuxxy.GnomeBridge', 'BUS_NAME');
            assertEq(OBJECT_PATH, '/io/github/smlblr/Linuxxy/GnomeBridge', 'OBJECT_PATH');
            assertEq(INTERFACE_NAME, 'io.github.smlblr.Linuxxy.GnomeBridge1', 'INTERFACE_NAME');
            assertEq(STALE_ERROR, 'io.github.smlblr.Linuxxy.Error.Stale', 'STALE_ERROR');
            assertEq(ACCESS_DENIED_ERROR, 'io.github.smlblr.Linuxxy.Error.AccessDenied', 'ACCESS_DENIED_ERROR');
            assertEq(LINUXXY_MARKER, 'application/x-linuxxy', 'LINUXXY_MARKER');
        },
    },
    {
        name: 'INTERFACE_XML exports exactly two properties, one signal and one method',
        fn() {
            const node = Gio.DBusNodeInfo.new_for_xml(INTERFACE_XML);
            assertEq(node.interfaces.length, 1, 'interface count');
            const iface = node.lookup_interface(INTERFACE_NAME);
            assert(iface !== null, 'interface GnomeBridge1 not found');
            assertEq(iface.properties.length, 2, 'properties count');
            assertEq(iface.signals.length, 1, 'signals count');
            assertEq(iface.methods.length, 1, 'methods count');

            const protoProp = iface.lookup_property('ProtocolVersion');
            assert(protoProp !== null, 'ProtocolVersion property missing');
            assertEq(protoProp.signature, 'u', 'ProtocolVersion signature');
            assertEq(protoProp.flags, Gio.DBusPropertyInfoFlags.READABLE, 'ProtocolVersion flags');

            const shellProp = iface.lookup_property('ShellVersion');
            assert(shellProp !== null, 'ShellVersion property missing');
            assertEq(shellProp.signature, 's', 'ShellVersion signature');
            assertEq(shellProp.flags, Gio.DBusPropertyInfoFlags.READABLE, 'ShellVersion flags');

            const sig = iface.lookup_signal('SelectionChanged');
            assert(sig !== null, 'SelectionChanged signal missing');
            assertEq(sig.args.length, 6, 'SelectionChanged args count');
            assertEq(sig.args.map(a => a.signature).join(''), 'tsasssb', 'SelectionChanged signature');

            const method = iface.lookup_method('ReadSelection');
            assert(method !== null, 'ReadSelection method missing');
            assertEq(method.in_args.length, 3, 'ReadSelection in_args count');
            assertEq(method.in_args.map(a => a.signature).join(''), 'tsh', 'ReadSelection in_args signature');
            assertEq(method.out_args.length, 1, 'ReadSelection out_args count');
            assertEq(method.out_args[0].signature, 't', 'ReadSelection out_args signature');
        },
    },
    {
        name: 'fromLinuxxy detects application/x-linuxxy marker accurately',
        fn() {
            assertEq(fromLinuxxy(['text/plain']), false, 'plain text');
            assertEq(fromLinuxxy(['text/plain', 'application/x-linuxxy']), true, 'marker present');
            assertEq(fromLinuxxy(['application/x-linuxxy']), true, 'marker only');
            assertEq(fromLinuxxy([]), false, 'empty array');
            assertEq(fromLinuxxy(null), false, 'null input');
            assertEq(fromLinuxxy('application/x-linuxxy'), false, 'string instead of array');
        },
    },
    {
        name: 'callerAllowed enforces strict match with unique bus name owner',
        fn() {
            assertEq(callerAllowed(null, ':1.42'), false, 'null sender');
            assertEq(callerAllowed('', ':1.42'), false, 'empty sender');
            assertEq(callerAllowed(':1.43', ':1.42'), false, 'mismatching sender');
            assertEq(callerAllowed(':1.42', ':1.42'), true, 'matching sender');
            assertEq(callerAllowed(':1.42', null), false, 'null appOwner');
            assertEq(callerAllowed(':1.42', ''), false, 'empty appOwner');
        },
    },
    {
        name: 'SerialCounter starts at 1 and increases monotonically',
        fn() {
            const counter = new SerialCounter();
            assertEq(counter.current, 0, 'initial value');
            assertEq(counter.next(), 1, 'first call is 1');
            assertEq(counter.next(), 2, 'second call is 2');
            assertEq(counter.current, 2, 'current tracks next');
            counter.reset();
            assertEq(counter.current, 0, 'reset resets to 0');
            assertEq(counter.next(), 1, 'next after reset is 1');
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
