// A minimal org.kde.StatusNotifierWatcher on the headless session bus (TASK-3.4.5): the headless
// shell runs no AppIndicator extension, so without it the app registers no panel icon and an idle
// measurement would prove nothing about it. It reports a host, records every
// RegisterStatusNotifierItem(service) call as `<service>` lines in the file in ARGV[0], and
// nothing else. Usage: gjs -m sni-watcher.js <log>
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';

const logPath = ARGV[0];
const registered = [];
const info = Gio.DBusNodeInfo.new_for_xml(`
<node>
  <interface name="org.kde.StatusNotifierWatcher">
    <method name="RegisterStatusNotifierItem"><arg type="s" direction="in" name="service"/></method>
    <method name="RegisterStatusNotifierHost"><arg type="s" direction="in" name="service"/></method>
    <property name="RegisteredStatusNotifierItems" type="as" access="read"/>
    <property name="IsStatusNotifierHostRegistered" type="b" access="read"/>
    <property name="ProtocolVersion" type="i" access="read"/>
    <signal name="StatusNotifierItemRegistered"><arg type="s"/></signal>
    <signal name="StatusNotifierHostRegistered"/>
  </interface>
</node>`);

function record(line) {
    const out = Gio.File.new_for_path(logPath).append_to(Gio.FileCreateFlags.NONE, null);
    out.write_all(new TextEncoder().encode(`${line}\n`), null);
    out.close(null);
}

Gio.bus_own_name(
    Gio.BusType.SESSION,
    'org.kde.StatusNotifierWatcher',
    Gio.BusNameOwnerFlags.NONE,
    connection => {
        connection.register_object(
            '/StatusNotifierWatcher',
            info.interfaces[0],
            (conn, _sender, _path, _iface, method, params, invocation) => {
                const [service] = params.deepUnpack();
                if (method === 'RegisterStatusNotifierItem') {
                    registered.push(service);
                    record(service);
                    conn.emit_signal(null, '/StatusNotifierWatcher', 'org.kde.StatusNotifierWatcher',
                        'StatusNotifierItemRegistered', new GLib.Variant('(s)', [service]));
                }
                invocation.return_value(null);
            },
            (_conn, _sender, _path, _iface, name) => {
                switch (name) {
                case 'RegisteredStatusNotifierItems': return new GLib.Variant('as', registered);
                case 'IsStatusNotifierHostRegistered': return new GLib.Variant('b', true);
                case 'ProtocolVersion': return new GLib.Variant('i', 0);
                default: return null;
                }
            },
            null);
    },
    () => {},
    () => {});

new GLib.MainLoop(null, false).run();
