#!/usr/bin/env gjs -m
// Drives the live GNOME session for tests/e2e/live.md (TASK-2.4.1, TASK-2.4.2): keys through
// org.gnome.Mutter.RemoteDesktop, screenshots through org.gnome.Mutter.ScreenCast. One command per
// stdin line, one "ok ..." / "err ..." line back, so a shell script can drive it as a coprocess.
// Commands: tap <keysym> | down <keysym> | up <keysym> | combo <Mod+Mod+key> | type <text> |
// move <x> <y> (monitor pixels) | click | rclick | mclick | mdown | mup (left button, for drags) | sleep <ms> | shot <path.png> | rec <dir> <frames> | quit.
// `rec` records at 30 fps into <dir>/fNNN.png while later commands run (row-extent.js reads them).
// The top-bar indicator's stop button ends the session.
// One driver at a time: it holds `~/.cache/live-drive.lock` (flock) while it runs, the lock other
// drivers of this desktop take too, and exits 75 naming the holder when another driver has it.
import Gdk from 'gi://Gdk?version=4.0';
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import GioUnix from 'gi://GioUnix';
import system from 'system';

const LOCK = GLib.build_filenamev([GLib.get_user_cache_dir(), 'live-drive.lock']);
const LOCKED_ENV = 'COPPY_LIVE_DRIVE_LOCKED';
const LOCK_BUSY = 75;

function readText(path) {
    try {
        return new TextDecoder().decode(GLib.file_get_contents(path)[1]);
    } catch {
        return '';
    }
}

// The nearest `claude` process above this one names the session, as the other drivers record it.
function sessionOwner() {
    let pid = new Gio.Credentials().get_unix_pid();
    for (let i = 0; i < 64 && pid > 1; i++) {
        pid = Number(readText(`/proc/${pid}/stat`).split(')').pop().trim().split(/\s+/)[1]);
        if (readText(`/proc/${pid}/comm`).trim() === 'claude')
            return `claude:${pid}`;
    }
    return `live-drive.js:${new Gio.Credentials().get_unix_pid()}`;
}

// flock(1) holds the lock for the re-run's whole life; the kernel frees it on any exit.
if (!GLib.getenv(LOCKED_ENV)) {
    GLib.mkdir_with_parents(GLib.get_user_cache_dir(), 0o700);
    // A subprocess reads /dev/null unless told otherwise; the commands arrive on this stdin.
    const launcher = new Gio.SubprocessLauncher({flags: Gio.SubprocessFlags.STDIN_INHERIT});
    launcher.setenv(LOCKED_ENV, '1', true);
    const self = GLib.filename_from_uri(import.meta.url)[0];
    const child = launcher.spawnv(['flock', '--nonblock', '--conflict-exit-code', `${LOCK_BUSY}`,
        LOCK, 'gjs', '-m', self, ...system.programArgs]);
    child.wait(null);
    const code = child.get_if_exited() ? child.get_exit_status() : 1;
    if (code === LOCK_BUSY) {
        let holder = readText(LOCK).trim();
        try {
            const d = JSON.parse(holder);
            holder = `serve pid ${d.serve}, session ${d.owner}, since ${d.since}`;
        } catch {}
        printerr(`err another session is driving the screen (${holder || 'unknown'}); stop it first`);
    }
    system.exit(code);
}
{
    const record = JSON.stringify({serve: new Gio.Credentials().get_unix_pid(), owner: sessionOwner(),
        since: GLib.DateTime.new_now_local().format('%H:%M:%S')});
    // In place: replacing the file would leave the lock on an inode nobody else opens.
    const io = Gio.File.new_for_path(LOCK).open_readwrite(null);
    io.truncate(0, null);
    io.get_output_stream().write_all(new TextEncoder().encode(record), null);
    io.close(null);
}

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
// Modifiers go by evdev keycode: under some layouts (tr) Mutter maps the Alt_L keysym to the
// virtual <ALT> key, which fires shell keybindings but never reaches a client's modifier state.
const MOD_KEYCODES = {Alt: 56, Ctrl: 29, Shift: 42, Super: 125};

function modKey(name, pressed) {
    call(RD, rdPath, `${RD}.Session`, 'NotifyKeyboardKeycode', new GLib.Variant('(ub)', [MOD_KEYCODES[name], pressed]));
}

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
    // Human-like holds: a modifier needs time to reach the client's keyboard state first.
    for (const m of parts) {
        modKey(m, true);
        pause(60);
    }
    key(last, true);
    pause(60);
    key(last, false);
    for (const m of parts.reverse()) {
        pause(60);
        modKey(m, false);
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
            case 'down': if (arg in MOD_KEYCODES) modKey(arg, true); else key(arg, true); break;
            case 'up': if (arg in MOD_KEYCODES) modKey(arg, false); else key(arg, false); break;
            case 'combo': combo(arg); break;
            case 'type': typeText(arg); break;
            case 'sleep': pause(Number(arg)); break;
            case 'move': {
                const [x, y] = arg.split(' ').map(Number);
                call(RD, rdPath, `${RD}.Session`, 'NotifyPointerMotionAbsolute',
                    new GLib.Variant('(sdd)', [streamPath, x, y]));
                break;
            }
            case 'shot':
                if (nodeId === null)
                    throw new Error('no ScreenCast stream yet');
                if (!shot(arg))
                    throw new Error('gst-launch failed');
                break;
            case 'mdown': case 'mup':
                call(RD, rdPath, `${RD}.Session`, 'NotifyPointerButton', new GLib.Variant('(ib)', [272, cmd === 'mdown']));
                break;
            case 'click': case 'rclick': case 'mclick': {
                const button = {click: 272, rclick: 273, mclick: 274}[cmd]; // BTN_LEFT, BTN_RIGHT, BTN_MIDDLE
                call(RD, rdPath, `${RD}.Session`, 'NotifyPointerButton', new GLib.Variant('(ib)', [button, true]));
                pause(40);
                call(RD, rdPath, `${RD}.Session`, 'NotifyPointerButton', new GLib.Variant('(ib)', [button, false]));
                break;
            }
            case 'rec': {
                if (nodeId === null)
                    throw new Error('no ScreenCast stream yet');
                const [dir, frames] = arg.split(' ');
                Gio.Subprocess.new(['gst-launch-1.0', '-q', 'pipewiresrc', `path=${nodeId}`, 'always-copy=true',
                    '!', 'videorate', '!', 'video/x-raw,framerate=30/1', '!', 'videoconvert', '!', 'pngenc',
                    '!', 'multifilesink', `location=${dir}/f%03d.png`, `max-files=${frames}`],
                Gio.SubprocessFlags.STDERR_SILENCE);
                break;
            }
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
