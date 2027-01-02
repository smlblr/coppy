// Coppy's KWin script (ADR-024). Coppy loads it into KWin at start; it holds the popup shortcut and tells
// the app where the pointer is and which window is active. Ids and geometry only, never a window title.
// The contract is KWinBridge1: crates/desktop/src/kde/bridge.rs.

const SERVICE = "io.github.smlblr.Coppy";
const PATH = "/io/github/smlblr/Coppy/KWinBridge1";
const INTERFACE = "io.github.smlblr.Coppy.KWinBridge1";
const PROTOCOL = 1;

function text(value) {
    return value === undefined || value === null ? "" : String(value);
}

function rect(r) {
    return [Math.round(r.x), Math.round(r.y), Math.round(r.width), Math.round(r.height)];
}

// A dialog can be copied from and pasted into as well; a panel cannot. Coppy's popup is a layer surface,
// which KWin calls a normal window named after the program.
function isSource(window) {
    return Boolean(window) && (window.normalWindow || window.dialog) && text(window.resourceClass) !== "coppy";
}

function press() {
    const pointer = workspace.cursorPos;
    const screens = workspace.screens;
    const under = workspace.screenAt(pointer);
    const active = workspace.activeWindow;
    callDBus(SERVICE, PATH, INTERFACE, "ShortcutActivated", JSON.stringify({
        pointer: [Math.round(pointer.x), Math.round(pointer.y)],
        output: Math.max(0, screens.findIndex(s => under && s.name === under.name)),
        outputs: screens.map(s => ({
            name: s.name,
            geometry: rect(s.geometry),
            work_area: rect(workspace.clientArea(KWin.MaximizeArea, s, workspace.currentDesktop)),
        })),
        window: isSource(active) ? {
            id: text(active.internalId),
            app_id: text(active.desktopFileName),
            resource_class: text(active.resourceClass),
            frame: rect(active.frameGeometry),
        } : null,
    }));
}

// Three empty strings: nothing that can be pasted into is active.
function reportActive(window) {
    const source = isSource(window);
    const id = source ? text(window.internalId) : "";
    const appId = source ? text(window.desktopFileName) : "";
    const resourceClass = source ? text(window.resourceClass) : "";
    // The service is D-Bus activatable: a report to a quit app would start it again.
    callDBus("org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus", "NameHasOwner", SERVICE,
        running => {
            if (running) {
                callDBus(SERVICE, PATH, INTERFACE, "ActiveWindowChanged", id, appId, resourceClass);
            }
        });
}

callDBus(SERVICE, PATH, INTERFACE, "Hello", PROTOCOL);
registerShortcut("coppy-popup", "Coppy: Open the popup", "Alt+V", press);
workspace.windowActivated.connect(reportActive);
reportActive(workspace.activeWindow);
