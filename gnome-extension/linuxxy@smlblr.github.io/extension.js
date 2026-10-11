import Gio from 'gi://Gio';
import * as Config from 'resource:///org/gnome/shell/misc/config.js';
import {Extension} from 'resource:///org/gnome/shell/extensions/extension.js';

import {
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
            null
        );
    }

    disable() {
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
}
