import Clutter from 'gi://Clutter';
import Gio from 'gi://Gio';
import GioUnix from 'gi://GioUnix';
import GLib from 'gi://GLib';
import GObject from 'gi://GObject';
import IBus from 'gi://IBus';
import Meta from 'gi://Meta';
import Shell from 'gi://Shell';
import St from 'gi://St';
import * as Config from 'resource:///org/gnome/shell/misc/config.js';
import * as Main from 'resource:///org/gnome/shell/ui/main.js';
import {Extension} from 'resource:///org/gnome/shell/extensions/extension.js';

// Writes {version, results} to $XDG_RUNTIME_DIR/coppy-surface.json, then owns READY_NAME: the answer to
// "does this symbol exist in this shell", by name only; the bridge checks prove behaviour.
const READY_NAME = 'io.github.smlblr.Coppy.SurfaceProbe';
const ROOTS = {Clutter, Gio, GioUnix, GLib, GObject, IBus, Meta, Shell, St, Main, global};
const OBJECT_CLASSES = [
    Meta.Window, Meta.Display, Meta.Selection, Meta.WindowActor, Meta.Context, Meta.Backend, Shell.Global,
    Clutter.Actor, Clutter.Event, Clutter.Seat, Clutter.VirtualInputDevice, Clutter.Backend, Clutter.ClickGesture,
    Gio.DBusMethodInvocation, Gio.DBusExportedObject, Gio.DBusConnection, Gio.Cancellable, Gio.OutputStream,
    Gio.UnixFDList, GioUnix.OutputStream, GioUnix.FDList, GLib.Variant, GLib.Bytes, GObject.Object,
    St.Widget, St.Icon, St.BoxLayout, St.Label,
].filter(c => c);
// JS signals (EventEmitter) have no GType; the probe only confirms the emitter's class is loadable.
const JS_SIGNALS = new Set(['activate']);

function dotted(symbol) {
    const [root, ...rest] = symbol.split('.');
    let object = ROOTS[root];
    for (const part of rest) {
        if (object === undefined || object === null)
            return false;
        try {
            object = object[part];
        } catch (_e) {
            return false;
        }
    }
    return object !== undefined;
}

function hasMethod(name) {
    return OBJECT_CLASSES.some(c => {
        try {
            return name in c.prototype;
        } catch (_e) {
            return false;
        }
    });
}

function hasSignal(name) {
    if (name.startsWith('notify::'))
        return name.slice('notify::'.length).replaceAll('-', '_') in global.display;
    if (JS_SIGNALS.has(name))
        return 'js';
    return OBJECT_CLASSES.some(c => {
        try {
            return c.$gtype && GObject.signal_lookup(name, c.$gtype) !== 0;
        } catch (_e) {
            return false;
        }
    });
}

async function resolve(symbol) {
    const [kind, ...rest] = symbol.split(':');
    const name = rest.join(':');
    switch (kind) {
    case 'import':
        try {
            await import(name);
            return true;
        } catch (_e) {
            return false;
        }
    case 'method':
        return hasMethod(name);
    case 'signal':
        return hasSignal(name);
    default:
        return dotted(symbol);
    }
}

export default class SurfaceProbe extends Extension {
    enable() {
        this._run().catch(e => logError(e, 'surface probe'));
    }

    disable() {
        if (this._owner)
            Gio.bus_unown_name(this._owner);
        this._owner = null;
    }

    async _run() {
        const list = GLib.getenv('COPPY_REPO_ROOT') + '/gnome-extension/shell-api-surface.txt';
        const [, bytes] = GLib.file_get_contents(list);
        const symbols = new TextDecoder().decode(bytes).split('\n')
            .map(line => line.replace(/\s+#.*$/, '').trim())
            .filter(line => line && !line.startsWith('#'));
        const results = {};
        for (const symbol of symbols)
            results[symbol] = await resolve(symbol);
        const out = JSON.stringify({version: Config.PACKAGE_VERSION, results});
        GLib.file_set_contents(`${GLib.getenv('XDG_RUNTIME_DIR')}/coppy-surface.json`, out);
        this._owner = Gio.bus_own_name(Gio.BusType.SESSION, READY_NAME, Gio.BusNameOwnerFlags.NONE, null, null, null);
    }
}
