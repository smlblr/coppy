export const PROTOCOL_VERSION = 1;
export const APP_BUS_NAME = 'io.github.smlblr.Linuxxy';
export const BUS_NAME = 'io.github.smlblr.Linuxxy.GnomeBridge';
export const OBJECT_PATH = '/io/github/smlblr/Linuxxy/GnomeBridge';
export const INTERFACE_NAME = 'io.github.smlblr.Linuxxy.GnomeBridge1';

// Export only implemented members (TASK-0.2.3).
export const INTERFACE_XML = `<node>
  <interface name="io.github.smlblr.Linuxxy.GnomeBridge1">
    <property name="ProtocolVersion" type="u" access="read"/>
    <property name="ShellVersion" type="s" access="read"/>
  </interface>
</node>`;

export function shellVersion(packageVersion) {
    if (typeof packageVersion !== 'string' || !/^\d+\.[A-Za-z0-9._-]+$/.test(packageVersion))
        throw new Error(`Invalid GNOME Shell version: ${String(packageVersion)}`);
    return packageVersion;
}
