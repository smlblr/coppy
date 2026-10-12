// Spike extension scaffold (TASK-0.3.2; PHASE-0.3-PLAN §4). Spikes S1-S4 share this throwaway
// extension, one module per spike, controlled through the spike-only interface below — never part
// of the product contract, and nothing under spikes/ ships.
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import {Extension} from 'resource:///org/gnome/shell/extensions/extension.js';

import S1Placement from './s1-placement.js';
import S2Selection from './s2-selection.js';
import S3Paste from './s3-paste.js';
import S4Stream from './s4-stream.js';

const BUS_NAME = 'io.github.smlblr.LinuxxySpike';
const OBJECT_PATH = '/io/github/smlblr/LinuxxySpike';

// Each module contributes its methods; the XML is the union of what is implemented.
const INTERFACE_XML = `<node>
  <interface name="io.github.smlblr.LinuxxySpike">
    <method name="S1Monitors">
      <arg name="monitors" type="s" direction="out"/>
    </method>
    <method name="S1Arm">
      <arg name="moment" type="s" direction="in"/>
      <arg name="x" type="i" direction="in"/>
      <arg name="y" type="i" direction="in"/>
    </method>
    <method name="S1Disarm"/>
    <method name="S1State">
      <arg name="state" type="s" direction="out"/>
    </method>
    <method name="S2SetSubclass">
      <arg name="mimes" type="as" direction="in"/>
      <arg name="result" type="s" direction="out"/>
    </method>
    <method name="S2SetMemory">
      <arg name="mime" type="s" direction="in"/>
      <arg name="text" type="s" direction="in"/>
      <arg name="result" type="s" direction="out"/>
    </method>
    <method name="S2Release"/>
    <method name="S2Status">
      <arg name="status" type="s" direction="out"/>
    </method>
    <method name="S2Mimetypes">
      <arg name="mimetypes" type="s" direction="out"/>
    </method>
    <method name="S2Keyboard">
      <arg name="result" type="s" direction="out"/>
    </method>
    <method name="S2Read">
      <arg name="mime" type="s" direction="in"/>
      <arg name="result" type="s" direction="out"/>
    </method>
    <method name="S2ReadResult">
      <arg name="result" type="s" direction="out"/>
    </method>
    <method name="S2SetMemoryFile">
      <arg name="mime" type="s" direction="in"/>
      <arg name="path" type="s" direction="in"/>
      <arg name="result" type="s" direction="out"/>
    </method>
    <method name="S3Send">
      <arg name="combo" type="s" direction="in"/>
      <arg name="result" type="s" direction="out"/>
    </method>
    <method name="S3Focused">
      <arg name="result" type="s" direction="out"/>
    </method>
    <method name="S3Windows">
      <arg name="result" type="s" direction="out"/>
    </method>
    <method name="S3Screenshot">
      <arg name="path" type="s" direction="in"/>
      <arg name="result" type="s" direction="out"/>
    </method>
    <method name="S4Animate">
      <arg name="result" type="s" direction="out"/>
    </method>
    <method name="S4Stop">
      <arg name="result" type="s" direction="out"/>
    </method>
    <method name="S4Reset">
      <arg name="result" type="s" direction="out"/>
    </method>
    <method name="S4Read">
      <arg name="mime" type="s" direction="in"/>
      <arg name="fd" type="h" direction="in"/>
      <arg name="handler_us" type="t" direction="out"/>
    </method>
    <method name="S4Stats">
      <arg name="stats" type="s" direction="out"/>
    </method>
    <method name="S4Types">
      <arg name="types" type="s" direction="out"/>
    </method>
  </interface>
</node>`;

export default class LinuxxySpikeExtension extends Extension {
    enable() {
        // Any session-bus peer may call this interface (clipboard read, keystrokes, screenshots), so
        // it runs only inside the isolated headless harness, which sets LINUXXY_SHELL_LOG (M0 review).
        if (!GLib.getenv('LINUXXY_SHELL_LOG')) {
            console.warn('linuxxy-spike: refusing to run outside the headless harness');
            return;
        }
        this._modules = [new S1Placement(), new S2Selection(), new S3Paste(), new S4Stream()];
        const implementation = {};
        for (const module of this._modules)
            Object.assign(implementation, module.interface);
        this._dbus = Gio.DBusExportedObject.wrapJSObject(INTERFACE_XML, implementation);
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
        for (const module of this._modules ?? [])
            module.destroy();
        this._modules = [];
    }
}
