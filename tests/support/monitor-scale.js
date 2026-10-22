// Sets one logical monitor's scale live through Mutter's display-config interface (what Settings
// does): a headless shell has no monitors.xml, and the interface validates against scale 1.
// Usage: gjs -m monitor-scale.js <logical-monitor-index> <scale>
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';

const DEST = 'org.gnome.Mutter.DisplayConfig';
const PATH = '/org/gnome/Mutter/DisplayConfig';
const IFACE = 'org.gnome.Mutter.DisplayConfig';
const conn = Gio.DBus.session;

function call(method, args) {
    return conn.call_sync(DEST, PATH, IFACE, method, args, null, Gio.DBusCallFlags.NONE, -1, null);
}

const [serial, monitors, logicalMonitors] = call('GetCurrentState', null).deepUnpack();
const currentMode = {};
for (const entry of monitors) {
    const info = entry[0];
    const current = entry[1].find(mode => mode[6] && mode[6]['is-current']);
    currentMode[info[0]] = current ? current[0] : '';
}
const target = Number.parseInt(ARGV[0], 10);
const scale = Number.parseFloat(ARGV[1]);
const newLogical = logicalMonitors.map((lm, i) => [
    lm[0], lm[1], i === target ? scale : lm[2], lm[3], lm[4],
    lm[5].map(ref => [ref[0], currentMode[ref[0]], {}]),
    {},
]);
// Method 1 (temporary): a persistent change (2) opens the shell's "Keep these display settings?"
// dialog, which takes keyboard focus from every window under test.
call('ApplyMonitorsConfig', new GLib.Variant('(uua(iiduba(ssa{sv}))a{sv})', [serial, 1, newLogical, {}]));
print(`scale=${scale}`);
