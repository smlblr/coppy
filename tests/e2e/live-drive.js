#!/usr/bin/env gjs -m
// Drives the live GNOME session for tests/e2e/live.md (TASK-2.4.1, TASK-2.4.2): keys through
// org.gnome.Mutter.RemoteDesktop, screenshots through org.gnome.Mutter.ScreenCast. One command per
// stdin line, one "ok ..." / "err ..." line back, so a shell script can drive it as a coprocess.
// Commands: tap <keysym> | down <keysym> | up <keysym> | combo <Mod+Mod+key> | type <text> |
// sleep <ms> | shot <path.png> | quit. The top-bar indicator's stop button ends the session.
import Gdk from 'gi://Gdk?version=4.0';
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import GioUnix from 'gi://GioUnix';

const bus = Gio.DBus.session;
const loop = GLib.MainLoop.new(null, false);

function call(dest, path, iface, method, args, replyType = null) {
    return bus.call_sync(dest, path, iface, method, args,
        replyType ? new GLib.VariantType(replyType) : null, Gio.DBusCallFlags.NONE, -1, null);
}

const RD = 'org.gnome.Mutter.RemoteDesktop';
const SC = 'org.gnome.Mutter.ScreenCast';
const [rdPath] = call(RD, '/org/gnome/Mutter/RemoteDesktop', RD, 'CreateSession', null, '(o)').deepUnpack();
const sessionId = bus.call_sync(RD, rdPath, 'org.freedesktop.DBus.Properties', 'Get',
    new GLib.Variant('(ss)', [`${RD}.Session`, 'SessionId']), null, Gio.DBusCallFlags.NONE, -1, null)
    .deepUnpack()[0].deepUnpack();
const [scPath] = call(SC, '/org/gnome/Mutter/ScreenCast', SC, 'CreateSession',
    new GLib.Variant('(a{sv})', [{'remote-desktop-session-id': new GLib.Variant('s', sessionId)}]), '(o)').deepUnpack();
const [streamPath] = call(SC, scPath, `${SC}.Session`, 'RecordMonitor',
    new GLib.Variant('(sa{sv})', ['', {'cursor-mode': new GLib.Variant('u', 1)}]), '(o)').deepUnpack();

let nodeId = null;
bus.signal_subscribe(SC, `${SC}.Stream`, 'PipeWireStreamAdded', streamPath, null,
    Gio.DBusSignalFlags.NONE, (_c, _s, _p, _i, _n, params) => {
        [nodeId] = params.deepUnpack();
    });
call(RD, rdPath, `${RD}.Session`, 'Start', null);

const MODS = {Alt: 'Alt_L', Ctrl: 'Control_L', Shift: 'Shift_L', Super: 'Super_L'};

function keysym(name) {
    const sym = Gdk.keyval_from_name(MODS[name] ?? name);
    if (!sym || sym === Gdk.KEY_VoidSymbol)
        throw new Error(`unknown keysym ${name}`);
    return sym;
}

function key(name, pressed) {
    call(RD, rdPath, `${RD}.Session`, 'NotifyKeyboardKeysym', new GLib.Variant('(ub)', [keysym(name), pressed]));
}

function pause(ms) {
    GLib.usleep(ms * 1000);
}

function combo(spec) {
    const parts = spec.split('+');
    const last = parts.pop();
    for (const m of parts) {
        key(m, true);
        pause(15);
    }
    key(last, true);
    pause(30);
    key(last, false);
    for (const m of parts.reverse()) {
        pause(15);
        key(m, false);
    }
}

function typeText(text) {
    for (const ch of text) {
        const sym = Gdk.unicode_to_keyval(ch.codePointAt(0));
        call(RD, rdPath, `${RD}.Session`, 'NotifyKeyboardKeysym', new GLib.Variant('(ub)', [sym, true]));
        pause(12);
        call(RD, rdPath, `${RD}.Session`, 'NotifyKeyboardKeysym', new GLib.Variant('(ub)', [sym, false]));
        pause(12);
    }
}

function shot(path) {
    const proc = Gio.Subprocess.new(['gst-launch-1.0', '-q', 'pipewiresrc', `path=${nodeId}`, 'num-buffers=3',
        '!', 'videoconvert', '!', 'pngenc', 'snapshot=true', '!', 'filesink', `location=${path}`],
    Gio.SubprocessFlags.STDERR_SILENCE);
    proc.wait(null);
    return proc.get_successful();
}

const input = new Gio.DataInputStream({base_stream: new GioUnix.InputStream({fd: 0})});
const output = new Gio.DataOutputStream({base_stream: new GioUnix.OutputStream({fd: 1})});
// print() is block-buffered on a pipe; the driving script waits for each reply line.
function reply(line) {
    output.put_string(`${line}\n`, null);
    output.flush(null);
}

function next() {
    input.read_line_async(GLib.PRIORITY_DEFAULT, null, (stream, res) => {
        const [bytes] = stream.read_line_finish_utf8(res);
        if (bytes === null) {
            finish();
            return;
        }
        const [cmd, ...rest] = bytes.trim().split(' ');
        const arg = rest.join(' ');
        try {
            switch (cmd) {
            case 'tap': key(arg, true); pause(30); key(arg, false); break;
            case 'down': key(arg, true); break;
            case 'up': key(arg, false); break;
            case 'combo': combo(arg); break;
            case 'type': typeText(arg); break;
            case 'sleep': pause(Number(arg)); break;
            case 'shot':
                if (nodeId === null)
                    throw new Error('no ScreenCast stream yet');
                if (!shot(arg))
                    throw new Error('gst-launch failed');
                break;
            case 'quit': finish(); return;
            case '': break;
            default: throw new Error(`unknown command ${cmd}`);
            }
            reply(`ok ${cmd}`);
        } catch (e) {
            reply(`err ${cmd} ${e.message}`);
        }
        next();
    });
}

function finish() {
    try {
        call(RD, rdPath, `${RD}.Session`, 'Stop', null);
    } catch (_) {}
    loop.quit();
}

GLib.timeout_add(GLib.PRIORITY_DEFAULT, 300, () => {
    reply(`ready node=${nodeId}`);
    next();
    return GLib.SOURCE_REMOVE;
});
loop.run();
