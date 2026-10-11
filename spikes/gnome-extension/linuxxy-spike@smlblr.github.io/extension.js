// Spike extension scaffold (TASK-0.3.2; PHASE-0.3-PLAN §4). Spikes S1-S4 share this throwaway
// extension, one module per spike, controlled through the spike-only interface below — never part
// of the product contract, and nothing under spikes/ ships.
import Gio from 'gi://Gio';
import {Extension} from 'resource:///org/gnome/shell/extensions/extension.js';

import S1Placement from './s1-placement.js';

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
  </interface>
</node>`;

export default class LinuxxySpikeExtension extends Extension {
    enable() {
        this._modules = [new S1Placement()];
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
        for (const module of this._modules)
            module.destroy();
        this._modules = [];
    }
}
