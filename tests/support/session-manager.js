// A recording stand-in for org.gnome.SessionManager on the test bus (TASK-3.4.4): owns the name,
// answers Logout(u) and appends `Logout(<mode>)` to the file in ARGV[0]. The E10 flow asserts the
// call count; nothing here ever logs anyone out.
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';

const logPath = ARGV[0];
const info = Gio.DBusNodeInfo.new_for_xml(`
<node>
  <interface name="org.gnome.SessionManager">
    <method name="Logout"><arg type="u" direction="in" name="mode"/></method>
  </interface>
</node>`);

Gio.bus_own_name(
    Gio.BusType.SESSION,
    'org.gnome.SessionManager',
    Gio.BusNameOwnerFlags.NONE,
    connection => {
        connection.register_object(
            '/org/gnome/SessionManager',
            info.interfaces[0],
            (_connection, _sender, _path, _iface, method, params, invocation) => {
                const [mode] = params.deepUnpack();
                const file = Gio.File.new_for_path(logPath);
                const out = file.append_to(Gio.FileCreateFlags.NONE, null);
                out.write_all(new TextEncoder().encode(`${method}(${mode})\n`), null);
                out.close(null);
                invocation.return_value(null);
            },
            null,
            null);
    },
    () => {},
    () => {});

new GLib.MainLoop(null, false).run();
