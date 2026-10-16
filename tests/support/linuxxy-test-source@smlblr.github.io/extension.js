import Clutter from 'gi://Clutter';
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import Meta from 'gi://Meta';
import St from 'gi://St';
import {Extension} from 'resource:///org/gnome/shell/extensions/extension.js';

const BUS_NAME = 'io.github.smlblr.LinuxxyTestSource';
const OBJECT_PATH = '/io/github/smlblr/LinuxxyTestSource';
const SAMPLE_LIMIT = 20000;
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
    <method name="StartFrameProbe"/>
    <method name="StopFrameProbe">
      <arg name="intervals_ms" type="ad" direction="out"/>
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
        this._actor = null;
        this._paintId = 0;
        this._lastPaintUs = 0;
        this._intervalsMs = [];

        this._impl = {
            SetText: (mime, text) => {
                this._source = Meta.SelectionSourceMemory.new(mime, new GLib.Bytes(text));
                if (this._paintId) {
                    this._lastPaintUs = GLib.get_monotonic_time();
                    this._intervalsMs = [];
                }
                global.display.get_selection().set_owner(Meta.SelectionType.SELECTION_CLIPBOARD, this._source);
            },
            SetFile: (mime, path) => {
                const [ok, contents] = GLib.file_get_contents(path);
                if (!ok)
                    throw new Error(`Failed to read fixture: ${path}`);
                this._source = Meta.SelectionSourceMemory.new(mime, new GLib.Bytes(contents));
                if (this._paintId) {
                    this._lastPaintUs = GLib.get_monotonic_time();
                    this._intervalsMs = [];
                }
                global.display.get_selection().set_owner(Meta.SelectionType.SELECTION_CLIPBOARD, this._source);
            },
            SetPrimaryText: text => {
                this._primarySource = Meta.SelectionSourceMemory.new('text/plain', new GLib.Bytes(text));
                global.display.get_selection().set_owner(Meta.SelectionType.SELECTION_PRIMARY, this._primarySource);
            },
            StartFrameProbe: () => {
                this._startFrameProbe();
            },
            StopFrameProbe: () => {
                return this._stopFrameProbe();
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
        this._stopFrameProbe();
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

    _startFrameProbe() {
        this._intervalsMs = [];
        if (!this._actor) {
            // Without continuous stage motion a headless shell never repaints (TASK-0.3.5, TASK-1.3.4).
            this._actor = new St.Widget({
                style: 'background-color: #ff0000;',
                width: 10,
                height: 10,
                x: 0,
                y: 0,
            });
            global.stage.add_child(this._actor);
            this._actor.ease({
                x: 600,
                duration: 1000,
                mode: Clutter.AnimationMode.LINEAR,
                repeatCount: -1,
                autoReverse: true,
            });
        }
        if (!this._paintId) {
            this._lastPaintUs = GLib.get_monotonic_time();
            this._paintId = global.stage.connect('after-paint', () => {
                const nowUs = GLib.get_monotonic_time();
                const deltaMs = (nowUs - this._lastPaintUs) / 1000.0;
                this._lastPaintUs = nowUs;
                if (this._intervalsMs.length < SAMPLE_LIMIT)
                    this._intervalsMs.push(deltaMs);
            });
        }
    }

    _stopFrameProbe() {
        if (this._paintId) {
            global.stage.disconnect(this._paintId);
            this._paintId = 0;
        }
        if (this._actor) {
            this._actor.destroy();
            this._actor = null;
        }
        const out = this._intervalsMs;
        this._intervalsMs = [];
        return out;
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
