import Gio from 'gi://Gio';
import * as Config from 'resource:///org/gnome/shell/misc/config.js';
import {Extension} from 'resource:///org/gnome/shell/extensions/extension.js';

import {
    APP_BUS_NAME,
    BUS_NAME,
    INTERFACE_XML,
    OBJECT_PATH,
    PROTOCOL_VERSION,
    shellVersion,
} from './protocol.js';

export default class LinuxxyExtension extends Extension {
    enable() {
        this._impl = {
            get ProtocolVersion() {
                return PROTOCOL_VERSION;
            },
            get ShellVersion() {
                return shellVersion(Config.PACKAGE_VERSION);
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
            // The bridge name is released on every screen lock; without this line an impostor
            // taking it over is invisible (Phase-0.2 carry-over, TASK-0.3.1).
            () => console.log('linuxxy: bridge name lost')
        );
        this._appAlive = false;
        // The name owner answers "is the app alive?" without a call (PROJECT-PLAN §2.4: App1 is
        // consulted "only to learn that the app is alive").
        this._appWatchId = Gio.bus_watch_name_on_connection(
            Gio.DBus.session,
            APP_BUS_NAME,
            Gio.BusNameWatcherFlags.NONE,
            () => this._setAppAlive(true),
            () => this._setAppAlive(false)
        );
    }

    disable() {
        if (this._appWatchId) {
            Gio.bus_unwatch_name(this._appWatchId);
            this._appWatchId = null;
        }
        this._appAlive = false;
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
}
