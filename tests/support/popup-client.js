#!/usr/bin/env gjs
// Test client for the popup members (TASK-2.2.1): owns the app bus name (unless --foreign),
// calls PresentPopup asynchronously and opens the linuxxy-popup window without awaiting the reply.
// Prints `result=<s>` and `window=...` for the check script to parse.
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import Gtk from 'gi://Gtk?version=4.0';
import system from 'system';

const APP_BUS_NAME = 'io.github.smlblr.Linuxxy';
const BRIDGE_DEST = 'io.github.smlblr.Linuxxy.GnomeBridge';
const BRIDGE_OBJECT_PATH = '/io/github/smlblr/Linuxxy/GnomeBridge';
const BRIDGE_IFACE = 'io.github.smlblr.Linuxxy.GnomeBridge1';
const POPUP_TITLE = 'linuxxy-popup';
const CALL_TIMEOUT_MS = 3000;

function parseValue(text) {
    if (/^-?\d+$/.test(text))
        return new GLib.Variant('i', Number.parseInt(text, 10));
    return new GLib.Variant('d', Number.parseFloat(text));
}

function buildRequest(args) {
    const dict = {};
    if (args[0] && !args[0].includes('='))
        dict.mode = new GLib.Variant('s', args.shift());
    for (const arg of args) {
        const [key, value] = arg.split('=');
        dict[key] = parseValue(value);
    }
    return new GLib.Variant('(a{sv})', [dict]);
}

function main() {
    const argv = [...ARGV];
    const foreign = argv.includes('--foreign');
    const noWindow = argv.includes('--no-window');
    const stayMs = Number.parseInt(argv.find(a => a.startsWith('--stay-ms='))?.split('=')[1] ?? '2500', 10);
    const positional = argv.filter(a => !a.startsWith('--'));
    const command = positional.shift();

    if (!command) {
        printerr('usage: popup-client.js [--foreign] [--no-window] present [mode] [key=value...] | window <title> | monitor');
        system.exit(2);
    }

    if (command === 'monitor') {
        // Signals stay public (ADR-005); never own the app name while monitoring, and skip GTK:
        // a Gtk.Application with no window exits at once, so the subscriber is a plain main loop.
        const loop = GLib.MainLoop.new(null, false);
        const connection = Gio.DBus.session;
        connection.signal_subscribe(
            BRIDGE_DEST, BRIDGE_IFACE, 'ShortcutActivated', BRIDGE_OBJECT_PATH, null,
            Gio.DBusSignalFlags.NONE,
            (_conn, _sender, _obj, _iface, _signal, params) => {
                const [token, pointerX, pointerY, appId, wmClass] = params.deepUnpack();
                print(JSON.stringify({signal: 'ShortcutActivated', token, pointerX, pointerY, appId, wmClass}));
            }
        );
        connection.signal_subscribe(
            BRIDGE_DEST, BRIDGE_IFACE, 'PopupMoved', BRIDGE_OBJECT_PATH, null,
            Gio.DBusSignalFlags.NONE,
            (_conn, _sender, _obj, _iface, _signal, params) => {
                const [relX, relY] = params.deepUnpack();
                print(JSON.stringify({signal: 'PopupMoved', relX, relY}));
            }
        );
        quitLater(loop, stayMs);
        loop.run();
        return;
    }

    const app = new Gtk.Application({
        application_id: APP_BUS_NAME,
        flags: Gio.ApplicationFlags.NON_UNIQUE,
    });

    let ownedNameId = 0;
    const connection = Gio.DBus.session;

    app.connect('activate', () => {
        // The name-acquired callback runs later; without a hold, a GtkApplication that created no
        // window during activate quits immediately and the callback fires into a dead main loop.
        app.hold();
        const runCommand = () => {
            if (command === 'present') {
                const request = buildRequest(positional);
                let window = null;
                if (!noWindow) {
                    window = new Gtk.Window({
                        title: POPUP_TITLE,
                        defaultWidth: 450,
                        defaultHeight: 600,
                    });
                    app.add_window(window);
                }

                connection.call(
                    BRIDGE_DEST, BRIDGE_OBJECT_PATH, BRIDGE_IFACE, 'PresentPopup', request,
                    new GLib.VariantType('(s)'), Gio.DBusCallFlags.NONE, CALL_TIMEOUT_MS, null,
                    (conn, res) => {
                        try {
                            const [result] = conn.call_finish(res).deepUnpack();
                            print(`result=${result}`);
                        } catch (error) {
                            print(`ERROR ${error.message}`);
                        }
                        if (window)
                            print(`window=${window.get_width()}x${window.get_height()}`);
                        quitLater(app, stayMs);
                    }
                );

                // Sent before the window exists so the extension's window-created watch sees it; the
                // app must never await the reply before presenting (API-CONTRACT, TASK-2.2.3).
                window?.present();
                return;
            }

            if (command === 'window') {
                const title = positional[0] ?? 'focus-target';
                const window = new Gtk.Window({
                    title,
                    defaultWidth: 600,
                    defaultHeight: 400,
                });
                app.add_window(window);
                window.present();
                print(`window=${title}`);
                quitLater(app, stayMs);
                return;
            }

            printerr(`unknown command: ${command}`);
            system.exit(2);
        };

        if (foreign || command !== 'present') {
            // Only `present` needs the app name; the extension accepts the current unique owner.
            runCommand();
            return;
        }
        ownedNameId = Gio.bus_own_name_on_connection(
            connection, APP_BUS_NAME, Gio.BusNameOwnerFlags.NONE,
            () => runCommand(), () => {}
        );
    });

    app.run([]);
    if (ownedNameId)
        Gio.bus_unown_name(ownedNameId);
}

function quitLater(target, ms) {
    if (!(ms > 0))
        return;
    GLib.timeout_add(GLib.PRIORITY_DEFAULT, ms, () => {
        if (target instanceof Gtk.Application)
            target.release();
        target.quit();
        return GLib.SOURCE_REMOVE;
    });
}

main();
