import Gio from 'gi://Gio';
import GioUnix from 'gi://GioUnix';
import GLib from 'gi://GLib';
import Meta from 'gi://Meta';
import * as Config from 'resource:///org/gnome/shell/misc/config.js';
import {Extension} from 'resource:///org/gnome/shell/extensions/extension.js';

import {
    ACCESS_DENIED_ERROR,
    APP_BUS_NAME,
    BUS_NAME,
    INTERFACE_XML,
    OBJECT_PATH,
    PROTOCOL_VERSION,
    STALE_ERROR,
    TRANSFER_TIMEOUT_SECONDS,
    SerialCounter,
    callerAllowed,
    fromLinuxxy,
    shellVersion,
} from './protocol.js';

export default class LinuxxyExtension extends Extension {
    enable() {
        this._serial = new SerialCounter();
        this._debugTiming = GLib.getenv('LINUXXY_DEBUG_TIMING') === '1';
        this._appOwner = null;
        this._appAlive = false;
        this._transfers = new Set();

        this._impl = {
            get ProtocolVersion() {
                return PROTOCOL_VERSION;
            },
            get ShellVersion() {
                return shellVersion(Config.PACKAGE_VERSION);
            },
            ReadSelectionAsync: (params, invocation, fdList) => {
                this._handleReadSelectionAsync(params, invocation, fdList);
            },
        };

        this._dbus = Gio.DBusExportedObject.wrapJSObject(INTERFACE_XML, this._impl);
        this._dbus.export(Gio.DBus.session, OBJECT_PATH);

        this._nameId = Gio.bus_own_name_on_connection(
            Gio.DBus.session,
            BUS_NAME,
            Gio.BusNameOwnerFlags.NONE,
            null,
            null,
            () => console.log('linuxxy: bridge name lost')
        );

        // Track unique owner for caller checks (ADR-005, C-003).
        this._appWatchId = Gio.bus_watch_name_on_connection(
            Gio.DBus.session,
            APP_BUS_NAME,
            Gio.BusNameWatcherFlags.NONE,
            (_conn, _name, nameOwner) => {
                this._appOwner = nameOwner;
                this._setAppAlive(true);
            },
            () => {
                this._appOwner = null;
                this._setAppAlive(false);
            }
        );

        this._selection = global.display.get_selection();
        this._ownerChangedId = this._selection.connect(
            'owner-changed',
            (_sel, type, source) => this._onOwnerChanged(type, source)
        );
    }

    disable() {
        if (this._ownerChangedId) {
            this._selection.disconnect(this._ownerChangedId);
            this._ownerChangedId = null;
        }
        this._selection = null;

        if (this._appWatchId) {
            Gio.bus_unwatch_name(this._appWatchId);
            this._appWatchId = null;
        }
        this._appOwner = null;
        this._appAlive = false;

        this._cancelTransfers();
        this._transfers = null;
        this._serial?.reset();

        if (this._nameId) {
            Gio.bus_unown_name(this._nameId);
            this._nameId = null;
        }
        if (this._dbus) {
            this._dbus.unexport();
            this._dbus = null;
        }
        this._impl = null;
    }

    _setAppAlive(alive) {
        if (this._appAlive === alive)
            return;
        this._appAlive = alive;
        console.log(`linuxxy: app ${alive ? 'present' : 'gone'}`);
    }

    _onOwnerChanged(type, source) {
        if (type !== Meta.SelectionType.SELECTION_CLIPBOARD)
            return;

        const t0 = this._debugTiming ? GLib.get_monotonic_time() : 0;
        // A read of the previous owner can only answer stale bytes from now on.
        this._cancelTransfers();
        const serial = this._serial.next();
        const mimeTypes = source ? Array.from(this._selection.get_mimetypes(type) || []) : [];
        const isFromLinuxxy = fromLinuxxy(mimeTypes);

        let appId = '';
        let wmClass = '';
        const focusWindow = global.display.focus_window;
        if (focusWindow) {
            appId = focusWindow.get_gtk_application_id?.() ||
                    focusWindow.get_sandboxed_app_id?.() ||
                    '';
            wmClass = focusWindow.get_wm_class?.() || '';
        }

        this._dbus.emit_signal(
            'SelectionChanged',
            new GLib.Variant('(tsasssb)', [
                serial,
                'clipboard',
                mimeTypes,
                appId,
                wmClass,
                isFromLinuxxy,
            ])
        );

        if (this._debugTiming) {
            const dt = GLib.get_monotonic_time() - t0;
            console.log(`linuxxy: timing owner-changed serial=${serial} us=${dt}`);
        }
    }

    _handleReadSelectionAsync(params, invocation, fdList) {
        const t0 = this._debugTiming ? GLib.get_monotonic_time() : 0;
        const sender = invocation.get_sender();

        if (!callerAllowed(sender, this._appOwner)) {
            console.log('linuxxy: ReadSelection refused (not the app)');
            this._closeFdSilently(fdList, params?.[2]);
            invocation.return_dbus_error(
                ACCESS_DENIED_ERROR,
                'Caller is not the unique owner of io.github.smlblr.Linuxxy'
            );
            return;
        }

        const [serial, mimeType, fdIndex] = params;
        if (BigInt(serial) !== BigInt(this._serial.current)) {
            this._closeFdSilently(fdList, fdIndex);
            invocation.return_dbus_error(STALE_ERROR, 'Serial is no longer current');
            return;
        }

        let stolen = [];
        try {
            stolen = fdList ? fdList.steal_fds() : [];
        } catch (e) {
            invocation.return_gerror(e);
            return;
        }

        const rawFd = (typeof fdIndex === 'number' && fdIndex >= 0 && fdIndex < stolen.length)
            ? stolen[fdIndex]
            : -1;

        for (let i = 0; i < stolen.length; i++) {
            if (i !== fdIndex && stolen[i] >= 0) {
                try {
                    GLib.close(stolen[i]);
                } catch (_) {}
            }
        }

        if (rawFd < 0) {
            invocation.return_dbus_error(
                'org.gtk.GDBus.UnmappedGError.Quark._g_2dio_2derror_2dquark.Code0',
                'Invalid file descriptor'
            );
            return;
        }

        // One transfer in flight, each bounded in time: a source that never answers must not
        // pin fds and invocations in the shell (Phase-1.3 security review, finding 2).
        this._cancelTransfers();
        const stream = GioUnix.OutputStream.new(rawFd, true);
        const transfer = {cancellable: new Gio.Cancellable(), timeoutId: 0};
        transfer.timeoutId = GLib.timeout_add_seconds(
            GLib.PRIORITY_DEFAULT,
            TRANSFER_TIMEOUT_SECONDS,
            () => {
                transfer.timeoutId = 0;
                transfer.cancellable.cancel();
                return GLib.SOURCE_REMOVE;
            }
        );
        this._transfers.add(transfer);
        this._selection.transfer_async(
            Meta.SelectionType.SELECTION_CLIPBOARD,
            mimeType,
            -1,
            stream,
            transfer.cancellable,
            (sel, res) => {
                this._transfers?.delete(transfer);
                if (transfer.timeoutId) {
                    GLib.source_remove(transfer.timeoutId);
                    transfer.timeoutId = 0;
                }
                try {
                    sel.transfer_finish(res);
                    stream.close(null);
                    // C-013: transfer_finish returns boolean; return 0 written bytes.
                    invocation.return_value(new GLib.Variant('(t)', [0]));
                } catch (err) {
                    try {
                        stream.close(null);
                    } catch (_) {}
                    invocation.return_gerror(err);
                }
            }
        );

        if (this._debugTiming) {
            const dt = GLib.get_monotonic_time() - t0;
            console.log(`linuxxy: timing ReadSelection serial=${serial} us=${dt}`);
        }
    }

    _cancelTransfers() {
        for (const transfer of this._transfers ?? [])
            transfer.cancellable.cancel();
    }

    _closeFdSilently(fdList, _fdIndex) {
        try {
            if (fdList) {
                const stolen = fdList.steal_fds();
                for (const fd of stolen) {
                    if (fd >= 0)
                        GLib.close(fd);
                }
            }
        } catch (_) {}
    }
}
