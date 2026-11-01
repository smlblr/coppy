#!/usr/bin/env gjs
// Test client for the panel button members (TASK-3.2.4-R3). `listen <seconds> <out> <cmd>` owns the
// app's bus name, asks for the panel button with SetPanelIcon, appends every PanelIconActivated
// and PanelMenuActivated signal to <out> and obeys one command per line appended to <cmd>:
// visible=true|false, paused=true|false, ignore-next=true|false, label=<text>, icon=<name>, bad-icon, bad-menu, quit.
// `foreign` calls SetPanelIcon from a connection that does not own the name.
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import system from 'system';

const APP_BUS_NAME = 'io.github.smlblr.Coppy';
const BRIDGE_BUS_NAME = 'io.github.smlblr.Coppy.GnomeBridge';
const BRIDGE_PATH = '/io/github/smlblr/Coppy/GnomeBridge';
const BRIDGE_INTERFACE = 'io.github.smlblr.Coppy.GnomeBridge1';
const MENU = ['Open Coppy', 'Pause capture', 'Ignore next copy', 'Preferences…', 'Quit'];
const connection = Gio.DBus.session;

function setPanelIcon(entries) {
    try {
        connection.call_sync(BRIDGE_BUS_NAME, BRIDGE_PATH, BRIDGE_INTERFACE, 'SetPanelIcon',
            new GLib.Variant('(a{sv})', [entries]), null, Gio.DBusCallFlags.NONE, 3000, null);
        return 'ok';
    } catch (e) {
        return `error:${Gio.DBusError.get_remote_error(e) ?? e.message}`;
    }
}

const b = value => GLib.Variant.new_boolean(value);
const s = value => new GLib.Variant('s', value);

if (ARGV[0] === 'foreign') {
    print(`result=${setPanelIcon({visible: b(true)})}`);
    system.exit(0);
}

const [, seconds, outPath, cmdPath] = ARGV;
const log = Gio.File.new_for_path(outPath).append_to(Gio.FileCreateFlags.NONE, null);
function write(line) {
    log.write_all(new TextEncoder().encode(`${line}\n`), null);
    log.flush(null);
}

const loop = GLib.MainLoop.new(null, false);
let acquired = false;
Gio.bus_own_name_on_connection(connection, APP_BUS_NAME, Gio.BusNameOwnerFlags.NONE,
    () => {
        acquired = true;
        loop.quit();
    }, () => {});
if (!acquired)
    loop.run();
// Let the extension observe the name appearing (PROJECT-PLAN §2.4, ADR-005).
GLib.usleep(300000);

connection.signal_subscribe(BRIDGE_BUS_NAME, BRIDGE_INTERFACE, 'PanelIconActivated', BRIDGE_PATH, null,
    Gio.DBusSignalFlags.NONE, (_c, _s, _p, _i, _n, params) => {
        const [token, x, y, appId, wmClass] = params.deepUnpack();
        write(`signal PanelIconActivated token=${token} x=${x} y=${y} app=${appId} wm=${wmClass}`);
    });
connection.signal_subscribe(BRIDGE_BUS_NAME, BRIDGE_INTERFACE, 'PanelMenuActivated', BRIDGE_PATH, null,
    Gio.DBusSignalFlags.NONE, (_c, _s, _p, _i, _n, params) => {
        write(`signal PanelMenuActivated action=${params.deepUnpack()[0]}`);
    });

write(`result initial ${setPanelIcon({
    visible: b(true),
    paused: b(false),
    icon: s('io.github.smlblr.Coppy-panel-symbolic'),
    label: s(''),
    menu: new GLib.Variant('as', MENU),
})}`);

let done = 0;
GLib.timeout_add(GLib.PRIORITY_DEFAULT, 100, () => {
    const [ok, bytes] = GLib.file_get_contents(cmdPath);
    const lines = ok ? new TextDecoder().decode(bytes).split('\n').filter(l => l !== '') : [];
    for (; done < lines.length; done++) {
        const line = lines[done];
        let result;
        if (line === 'quit') {
            loop.quit();
            return GLib.SOURCE_REMOVE;
        } else if (line === 'bad-icon') {
            result = setPanelIcon({icon: s('../etc/passwd')});
        } else if (line === 'bad-menu') {
            result = setPanelIcon({menu: new GLib.Variant('as', ['only', 'two'])});
        } else {
            const [key, ...rest] = line.split('=');
            const value = rest.join('=');
            result = setPanelIcon({[key]: key === 'visible' || key === 'paused' || key === 'ignore-next' ? b(value === 'true') : s(value)});
        }
        write(`result ${line} ${result}`);
    }
    return GLib.SOURCE_CONTINUE;
});
GLib.timeout_add_seconds(GLib.PRIORITY_DEFAULT, Number(seconds), () => {
    loop.quit();
    return GLib.SOURCE_REMOVE;
});
loop.run();
