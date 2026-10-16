export const PROTOCOL_VERSION = 1;
export const APP_BUS_NAME = 'io.github.smlblr.Linuxxy';
export const BUS_NAME = 'io.github.smlblr.Linuxxy.GnomeBridge';
export const OBJECT_PATH = '/io/github/smlblr/Linuxxy/GnomeBridge';
// Matches the app's READ_DEADLINE: past it the app has given up on the read anyway.
export const TRANSFER_TIMEOUT_SECONDS = 30;
export const INTERFACE_NAME = 'io.github.smlblr.Linuxxy.GnomeBridge1';

export const STALE_ERROR = 'io.github.smlblr.Linuxxy.Error.Stale';
export const ACCESS_DENIED_ERROR = 'io.github.smlblr.Linuxxy.Error.AccessDenied';
export const LINUXXY_MARKER = 'application/x-linuxxy';

// Export only implemented members (TASK-0.2.3, TASK-1.3.1).
export const INTERFACE_XML = `<node>
  <interface name="io.github.smlblr.Linuxxy.GnomeBridge1">
    <property name="ProtocolVersion" type="u" access="read"/>
    <property name="ShellVersion" type="s" access="read"/>
    <signal name="SelectionChanged">
      <arg name="serial" type="t"/>
      <arg name="selection" type="s"/>
      <arg name="mime_types" type="as"/>
      <arg name="app_id" type="s"/>
      <arg name="wm_class" type="s"/>
      <arg name="from_linuxxy" type="b"/>
    </signal>
    <method name="ReadSelection">
      <arg name="serial" type="t" direction="in"/>
      <arg name="mime_type" type="s" direction="in"/>
      <arg name="fd" type="h" direction="in"/>
      <arg name="written" type="t" direction="out"/>
    </method>
  </interface>
</node>`;

export function shellVersion(packageVersion) {
    if (typeof packageVersion !== 'string' || !/^\d+\.[A-Za-z0-9._-]+$/.test(packageVersion))
        throw new Error(`Invalid GNOME Shell version: ${String(packageVersion)}`);
    return packageVersion;
}

export function fromLinuxxy(mimeTypes) {
    return Array.isArray(mimeTypes) && mimeTypes.includes(LINUXXY_MARKER);
}

export function callerAllowed(sender, appOwner) {
    return typeof sender === 'string' &&
        typeof appOwner === 'string' &&
        sender.length > 0 &&
        sender === appOwner;
}

export class SerialCounter {
    constructor(start = 0) {
        this._current = Number(start);
    }

    next() {
        this._current += 1;
        return this._current;
    }

    get current() {
        return this._current;
    }

    reset(start = 0) {
        this._current = Number(start);
    }
}

