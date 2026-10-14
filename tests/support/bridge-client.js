#!/usr/bin/env gjs
// Test helper for GNOME capture bridge D-Bus interaction (TASK-1.3.1).
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import system from 'system';

const APP_BUS_NAME = 'io.github.smlblr.Linuxxy';
const BRIDGE_BUS_NAME = 'io.github.smlblr.Linuxxy.GnomeBridge';
const BRIDGE_OBJECT_PATH = '/io/github/smlblr/Linuxxy/GnomeBridge';
const BRIDGE_INTERFACE = 'io.github.smlblr.Linuxxy.GnomeBridge1';

function sleep(ms) {
    const loop = GLib.MainLoop.new(null, false);
    GLib.timeout_add(GLib.PRIORITY_DEFAULT, ms, () => {
        loop.quit();
        return GLib.SOURCE_REMOVE;
    });
    loop.run();
}

async function main() {
    const action = ARGV[0];

    if (action === 'read') {
        const asOwner = ARGV[1] === '1';
        const serial = BigInt(ARGV[2]);
        const mimeType = ARGV[3];
        const fifoPath = ARGV[4];

        const loop = GLib.MainLoop.new(null, false);
        const connection = Gio.DBus.session;

        let nameId = 0;
        if (asOwner) {
            let acquired = false;
            nameId = Gio.bus_own_name_on_connection(
                connection,
                APP_BUS_NAME,
                Gio.BusNameOwnerFlags.NONE,
                () => {
                    acquired = true;
                    loop.quit();
                },
                () => {}
            );
            if (!acquired)
                loop.run();
            // Let the extension observe the name appearance (PROJECT-PLAN §2.4, ADR-005).
            sleep(150);
        }

        const fd = GLib.open(fifoPath, 1, 0); // O_WRONLY
        if (fd < 0) {
            console.error(`bridge-client: failed to open FIFO ${fifoPath}`);
            system.exit(1);
        }

        const fdList = Gio.UnixFDList.new();
        const handleIndex = fdList.append(fd);
        GLib.close(fd);

        let finished = false;
        connection.call_with_unix_fd_list(
            BRIDGE_BUS_NAME,
            BRIDGE_OBJECT_PATH,
            BRIDGE_INTERFACE,
            'ReadSelection',
            new GLib.Variant('(tsh)', [serial, mimeType, handleIndex]),
            new GLib.VariantType('(t)'),
            Gio.DBusCallFlags.NONE,
            5000,
            fdList,
            null,
            (conn, res) => {
                try {
                    const [reply] = conn.call_with_unix_fd_list_finish(res);
                    const [written] = reply.deepUnpack();
                    print(`OK written=${written}`);
                } catch (e) {
                    print(`ERROR ${e.message}`);
                }
                finished = true;
                loop.quit();
            }
        );

        if (!finished)
            loop.run();

        if (nameId > 0)
            Gio.bus_unown_name(nameId);

        return;
    }

    if (action === 'hold-name') {
        const loop = GLib.MainLoop.new(null, false);
        const connection = Gio.DBus.session;
        Gio.bus_own_name_on_connection(
            connection,
            APP_BUS_NAME,
            Gio.BusNameOwnerFlags.NONE,
            () => {
                print('ACQUIRED');
            },
            () => {
                print('LOST');
                loop.quit();
            }
        );
        loop.run();
        return;
    }

    if (action === 'monitor') {
        const loop = GLib.MainLoop.new(null, false);
        const connection = Gio.DBus.session;

        connection.signal_subscribe(
            BRIDGE_BUS_NAME,
            BRIDGE_INTERFACE,
            'SelectionChanged',
            BRIDGE_OBJECT_PATH,
            null,
            Gio.DBusSignalFlags.NONE,
            (_conn, _sender, _obj, _iface, _signal, params) => {
                const [serial, selection, mimeTypes, appId, wmClass, fromLinuxxy] = params.deepUnpack();
                const record = JSON.stringify({
                    serial: Number(serial),
                    selection,
                    mimeTypes,
                    appId,
                    wmClass,
                    fromLinuxxy,
                });
                print(record);
            }
        );

        loop.run();
        return;
    }

    console.error(`Unknown action: ${action}`);
    system.exit(1);
}

main().catch(err => {
    console.error(err);
    system.exit(1);
});
