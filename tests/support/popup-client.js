#!/usr/bin/env gjs
// Test client for the popup members (TASK-2.2.1): owns the app bus name (unless --foreign),
// calls PresentPopup asynchronously and opens the coppy-popup window without awaiting the reply.
// Prints `result=<s>` and `window=...` for the check script to parse.
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import Gdk from 'gi://Gdk?version=4.0';
import Gtk from 'gi://Gtk?version=4.0';
import system from 'system';

const APP_BUS_NAME = 'io.github.smlblr.Coppy';
const BRIDGE_DEST = 'io.github.smlblr.Coppy.GnomeBridge';
const BRIDGE_OBJECT_PATH = '/io/github/smlblr/Coppy/GnomeBridge';
const BRIDGE_IFACE = 'io.github.smlblr.Coppy.GnomeBridge1';
const TS_DEST = 'io.github.smlblr.CoppyTestSource';
const TS_OBJECT_PATH = '/io/github/smlblr/CoppyTestSource';
const TS_IFACE = 'io.github.smlblr.CoppyTestSource1';
const POPUP_TITLE = 'coppy-popup';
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
    // A second PresentPopup from the same process while the popup is mapped (the "existing" path).
    const again = argv.includes('--again');
    const appId = argv.find(a => a.startsWith('--app-id='))?.split('=')[1] ?? APP_BUS_NAME;
    const stayMs = Number.parseInt(argv.find(a => a.startsWith('--stay-ms='))?.split('=')[1] ?? '2500', 10);
    const slideSteps = (argv.find(a => a.startsWith('--slide-steps='))?.split('=')[1] ?? '')
        .split(',')
        .filter(s => s.length > 0)
        .map(s => Number.parseInt(s, 10));
    // Hides the window as the app closes the popup (C-075), then quits as usual.
    const hideAfterMs = Number.parseInt(argv.find(a => a.startsWith('--hide-after='))?.split('=')[1] ?? '0', 10);
    const slideDelayMs = Number.parseInt(argv.find(a => a.startsWith('--slide-delay='))?.split('=')[1] ?? '600', 10);
    // TASK-2.2.1-R3: the real popup maps small and grows as its list allocates; `--grow=<height>`
    // lets a headless case reproduce that growth after the window is shown.
    // TASK-2.2.1-R3: the real popup maps small and grows as its list allocates; `--grow-steps`
    // resizes it one step at a time, `--grow-after` milliseconds apart.
    const growSteps = (argv.find(a => a.startsWith('--grow-steps='))?.split('=')[1] ?? '')
        .split(',')
        .filter(text => text.length > 0)
        .map(text => Number.parseInt(text, 10));
    const growAfterMs = Number.parseInt(
        argv.find(a => a.startsWith('--grow-after='))?.split('=')[1] ?? '300', 10);
    // TASK-2.2.1-R4: `--widen=<width>@<ms>` widens the shown window as the preview does.
    const widen = argv.find(a => a.startsWith('--widen='))?.split('=')[1]?.split('@')
        .map(text => Number.parseInt(text, 10));
    const refPath = argv.find(a => a.startsWith('--ref='))?.split('=')[1];
    const outPath = argv.find(a => a.startsWith('--out='))?.split('=')[1];
    // `app-window` calls FocusTarget once this file exists (the script creates it after focusing).
    const whenPath = argv.find(a => a.startsWith('--when='))?.split('=')[1];
    // A second call from the presenting process itself (FocusTarget must see its own pid).
    const callFocusTarget = argv.includes('--call-focus-target');
    const positional = argv.filter(a => !a.startsWith('--'));
    const command = positional.shift();

    if (!command) {
        printerr('usage: popup-client.js [--foreign] [--no-window] hold-name | present [mode] [key=value...] [--call-focus-target] | window <title> | app-window <title> --when=PATH | monitor | paste <token> <combo> | canary-paste <token> <combo> <text> | terminal <token> | slide <extra_width> | focus-target | write-selection <mime> <nbytes> [--ref=PATH] | read-clipboard <mime> [--out=PATH] | clipboard-mimetypes');
        system.exit(2);
    }

    if (command === 'hold-name') {
        // An app stand-in for checks that only press the shortcut: with no owner of the app name the
        // extension starts the app instead of emitting (TASK-4.2.2). Replaceable by `present` clients.
        const loop = GLib.MainLoop.new(null, false);
        for (const name of [APP_BUS_NAME, `${APP_BUS_NAME}.Ready`]) {
            Gio.bus_own_name_on_connection(
                Gio.DBus.session, name, Gio.BusNameOwnerFlags.ALLOW_REPLACEMENT,
                () => print(`name-held ${name}`), null
            );
        }
        quitLater(loop, stayMs);
        loop.run();
        return;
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
        application_id: appId,
        flags: Gio.ApplicationFlags.NON_UNIQUE,
    });

    let ownedNameId = 0;
    const connection = Gio.DBus.session;

    app.connect('activate', () => {
        // The name-acquired callback runs later; without a hold, a GtkApplication that created no
        // window during activate quits immediately and the callback fires into a dead main loop.
        app.hold();
        let commandRan = false;
        const callBridge = (method, args, replyType, printFn, doQuit = true) => {
            connection.call(
                BRIDGE_DEST, BRIDGE_OBJECT_PATH, BRIDGE_IFACE, method, args,
                replyType, Gio.DBusCallFlags.NONE, CALL_TIMEOUT_MS, null,
                (conn, res) => {
                    try {
                        printFn(conn.call_finish(res).deepUnpack());
                    } catch (error) {
                        print(`ERROR ${error.message}`);
                    }
                    if (doQuit)
                        quitLater(app, stayMs);
                }
            );
        };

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
                        if (window && widen) {
                            GLib.timeout_add(GLib.PRIORITY_DEFAULT, widen[1], () => {
                                window.set_default_size(widen[0], window.get_height());
                                return GLib.SOURCE_REMOVE;
                            });
                        }
                        if (window && growSteps.length > 0) {
                            let step = 0;
                            const grow = () => {
                                window.set_default_size(450, growSteps[step]);
                                step += 1;
                                return step < growSteps.length ? GLib.SOURCE_CONTINUE
                                    : GLib.SOURCE_REMOVE;
                            };
                            GLib.timeout_add(GLib.PRIORITY_DEFAULT, growAfterMs, grow);
                        }
                        if (callFocusTarget) {
                            callBridge('FocusTarget', null, new GLib.VariantType('(uss)'),
                                ([token, app, wm]) =>
                                    print(`focus_target=token=${token} app_id=${app} wm_class=${wm}`));
                            return;
                        }
                        if (again) {
                            callBridge('PresentPopup', buildRequest(['center']),
                                new GLib.VariantType('(s)'), ([result2]) => print(`result2=${result2}`));
                            return;
                        }
                        if (slideSteps.length > 0) {
                            let stepIdx = 0;
                            const runNextSlide = () => {
                                if (stepIdx >= slideSteps.length) {
                                    quitLater(app, stayMs);
                                    return;
                                }
                                const extraWidth = slideSteps[stepIdx++];
                                callBridge(
                                    'SlidePopup', new GLib.Variant('(i)', [extraWidth]), new GLib.VariantType('(s)'),
                                    ([res]) => {
                                        print(`slide_step=${extraWidth} result=${res}`);
                                        GLib.timeout_add(GLib.PRIORITY_DEFAULT, slideDelayMs, () => {
                                            runNextSlide();
                                            return GLib.SOURCE_REMOVE;
                                        });
                                    },
                                    false
                                );
                            };
                            GLib.timeout_add(GLib.PRIORITY_DEFAULT, slideDelayMs, () => {
                                runNextSlide();
                                return GLib.SOURCE_REMOVE;
                            });
                            return;
                        }
                        if (window && hideAfterMs > 0) {
                            GLib.timeout_add(GLib.PRIORITY_DEFAULT, hideAfterMs, () => {
                                window.set_visible(false);
                                return GLib.SOURCE_REMOVE;
                            });
                        }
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

            // A window of the app's own process that is not the popup (TASK-3.1.1-R1).
            if (command === 'app-window') {
                const title = positional[0] ?? 'coppy-preferences';
                const window = new Gtk.Window({
                    title,
                    defaultWidth: 500,
                    defaultHeight: 400,
                });
                app.add_window(window);
                window.present();
                print(`window=${title}`);
                GLib.timeout_add(GLib.PRIORITY_DEFAULT, 100, () => {
                    if (!whenPath || !GLib.file_test(whenPath, GLib.FileTest.EXISTS))
                        return GLib.SOURCE_CONTINUE;
                    callBridge('FocusTarget', null, new GLib.VariantType('(uss)'),
                        ([token, app, wm]) =>
                            print(`focus_target=token=${token} app_id=${app} wm_class=${wm}`));
                    return GLib.SOURCE_REMOVE;
                });
                return;
            }

            if (command === 'paste' || command === 'canary-paste') {
                const token = Number.parseInt(positional[0], 10);
                const combo = positional[1];
                const request = new GLib.Variant('(us)', [token, combo]);
                const printResult = ([result]) => print(`result=${result}`);

                if (command === 'paste') {
                    callBridge('ReturnFocusAndPaste', request, new GLib.VariantType('(s)'), printResult);
                    return;
                }

                // The live smoke's canary: own the clipboard while this window has focus, then ask
                // the extension to re-activate the paste target (the token's window) and paste.
                // GTK4 has no Gtk.Clipboard — the clipboard is GDK's (GdkClipboard).
                const text = positional[2] ?? '';
                const window = new Gtk.Window({
                    title: 'coppy-smoke',
                    defaultWidth: 400,
                    defaultHeight: 200,
                });
                app.add_window(window);
                window.present();
                // Never let a live run hang: if anything below wedges, the client still exits.
                GLib.timeout_add(GLib.PRIORITY_DEFAULT, 15000, () => {
                    print('ERROR canary-paste did not finish within 15 s');
                    app.quit();
                    return GLib.SOURCE_REMOVE;
                });
                GLib.timeout_add(GLib.PRIORITY_DEFAULT, 600, () => {
                    try {
                        const clipboard = Gdk.Display.get_default().get_clipboard();
                        clipboard.set_content(Gdk.ContentProvider.new_for_value(text));
                        print(`canary=${text}`);
                    } catch (error) {
                        print(`ERROR canary: ${error.message}`);
                    }
                    callBridge('ReturnFocusAndPaste', request, new GLib.VariantType('(s)'), printResult);
                    return GLib.SOURCE_REMOVE;
                });
                return;
            }

            if (command === 'terminal') {
                const token = Number.parseInt(positional[0], 10);
                callBridge(
                    'TargetIsTerminal', new GLib.Variant('(u)', [token]), new GLib.VariantType('(b)'),
                    ([terminal]) => print(`terminal=${terminal}`)
                );
                return;
            }

            if (command === 'slide') {
                const extraWidth = Number.parseInt(positional[0] ?? '0', 10);
                callBridge(
                    'SlidePopup', new GLib.Variant('(i)', [extraWidth]), new GLib.VariantType('(s)'),
                    ([result]) => print(`result=${result}`)
                );
                return;
            }

            if (command === 'focus-target') {
                callBridge(
                    'FocusTarget', null, new GLib.VariantType('(uss)'),
                    ([token, app, wm]) => print(`focus_target=token=${token} app_id=${app} wm_class=${wm}`)
                );
                return;
            }

            if (command === 'write-selection') {
                const mimeType = positional[0];
                const nbytes = Number.parseInt(positional[1] ?? '0', 10);
                // Deterministic bytes (i & 0xFF): NUL at 0 and non-UTF-8 all through, so the
                // read-back proves byte fidelity rather than text conversion (TASK-3.1.1).
                const bytes = new Uint8Array(nbytes);
                for (let i = 0; i < nbytes; i++)
                    bytes[i] = i & 0xFF;
                if (refPath)
                    GLib.file_set_contents(refPath, bytes);
                callBridge(
                    'WriteSelection', new GLib.Variant('(say)', [mimeType, bytes]), null,
                    () => print('write_selection=ok')
                );
                return;
            }

            if (command === 'read-clipboard') {
                const mimeType = positional[0];
                connection.call(
                    TS_DEST, TS_OBJECT_PATH, TS_IFACE, 'ReadClipboard',
                    new GLib.Variant('(s)', [mimeType]), new GLib.VariantType('(ay)'),
                    Gio.DBusCallFlags.NONE, CALL_TIMEOUT_MS, null,
                    (conn, res) => {
                        try {
                            const [data] = conn.call_finish(res).deepUnpack();
                            if (outPath)
                                GLib.file_set_contents(outPath, data);
                            print(`read=${data.length} bytes`);
                        } catch (error) {
                            print(`ERROR ${error.message}`);
                        }
                        quitLater(app, stayMs);
                    }
                );
                return;
            }

            if (command === 'clipboard-mimetypes') {
                connection.call(
                    TS_DEST, TS_OBJECT_PATH, TS_IFACE, 'ClipboardMimetypes',
                    null, new GLib.VariantType('(as)'),
                    Gio.DBusCallFlags.NONE, CALL_TIMEOUT_MS, null,
                    (conn, res) => {
                        try {
                            const [mimes] = conn.call_finish(res).deepUnpack();
                            print(`mimetypes=${mimes.join(',')}`);
                        } catch (error) {
                            print(`ERROR ${error.message}`);
                        }
                        quitLater(app, stayMs);
                    }
                );
                return;
            }

            printerr(`unknown command: ${command}`);
            system.exit(2);
        };

        const needsOwner = ['present', 'app-window', 'paste', 'canary-paste', 'terminal', 'slide', 'focus-target', 'write-selection'].includes(command);
        if (foreign || !needsOwner) {
            // Only the bridge methods need the app name; the extension accepts the current owner.
            runCommand();
            return;
        }
        ownedNameId = Gio.bus_own_name_on_connection(
            // ALLOW_REPLACEMENT | REPLACE: the test drives present and paste from short-lived
            // processes; each acting process becomes the owner at action time (D-Bus only lets a
            // name be replaced when its current owner allowed it — the real app owns it outright).
            connection, APP_BUS_NAME,
            Gio.BusNameOwnerFlags.ALLOW_REPLACEMENT | Gio.BusNameOwnerFlags.REPLACE,
            () => {
                // A replaced owner is re-queued and re-acquires the name when the replacing client
                // exits: run the command once, or a long-lived popup would present itself again.
                if (commandRan)
                    return;
                commandRan = true;
                // Give the extension's name watch a moment to see the new owner (ADR-005 check).
                GLib.timeout_add(GLib.PRIORITY_DEFAULT, 150, () => {
                    runCommand();
                    return GLib.SOURCE_REMOVE;
                });
            },
            () => print('name-lost')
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
