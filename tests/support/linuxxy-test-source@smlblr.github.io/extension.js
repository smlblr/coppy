import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import Meta from 'gi://Meta';
import {Extension} from 'resource:///org/gnome/shell/extensions/extension.js';

const BUS_NAME = 'io.github.smlblr.LinuxxyTestSource';
const OBJECT_PATH = '/io/github/smlblr/LinuxxyTestSource';
const INTERFACE_XML = `<node>
  <interface name="io.github.smlblr.LinuxxyTestSource1">
    <method name="SetText">
      <arg name="mime" type="s" direction="in"/>
      <arg name="text" type="s" direction="in"/>
    </method>
    <method name="SetFile">
      <arg name="mime" type="s" direction="in"/>
      <arg name="path" type="s" direction="in"/>
    </method>
    <method name="SetPrimaryText">
      <arg name="text" type="s" direction="in"/>
    </method>
  </interface>
</node>`;

export default class LinuxxyTestSourceExtension extends Extension {
    enable() {
        // Harness-only guard: refuse to start unless running under the test harness (TASK-1.3.1).
        if (!GLib.getenv('LINUXXY_SHELL_LOG')) {
            console.log('linuxxy-test-source: LINUXXY_SHELL_LOG unset, refusing enable');
            return;
        }

        this._source = null;
        this._primarySource = null;

        this._impl = {
            SetText: (mime, text) => {
                this._source = Meta.SelectionSourceMemory.new(mime, new GLib.Bytes(text));
                global.display.get_selection().set_owner(Meta.SelectionType.SELECTION_CLIPBOARD, this._source);
            },
            SetFile: (mime, path) => {
                const [ok, contents] = GLib.file_get_contents(path);
                if (!ok)
                    throw new Error(`Failed to read fixture: ${path}`);
                this._source = Meta.SelectionSourceMemory.new(mime, new GLib.Bytes(contents));
                global.display.get_selection().set_owner(Meta.SelectionType.SELECTION_CLIPBOARD, this._source);
            },
            SetPrimaryText: text => {
                this._primarySource = Meta.SelectionSourceMemory.new('text/plain', new GLib.Bytes(text));
                global.display.get_selection().set_owner(Meta.SelectionType.SELECTION_PRIMARY, this._primarySource);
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
            () => console.log('linuxxy-test-source: bus name lost')
        );
    }

    disable() {
        this._releaseClipboard();
        this._releasePrimary();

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

    _releaseClipboard() {
        if (this._source) {
            global.display.get_selection().unset_owner(Meta.SelectionType.SELECTION_CLIPBOARD, this._source);
            this._source = null;
        }
    }

    _releasePrimary() {
        if (this._primarySource) {
            global.display.get_selection().unset_owner(Meta.SelectionType.SELECTION_PRIMARY, this._primarySource);
            this._primarySource = null;
        }
    }
}
