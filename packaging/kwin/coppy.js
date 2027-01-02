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

function outputs() {
    return workspace.screens.map(s => ({
        name: s.name,
        geometry: rect(s.geometry),
        work_area: rect(workspace.clientArea(KWin.MaximizeArea, s, workspace.currentDesktop)),
    }));
}

function press() {
    const pointer = workspace.cursorPos;
    const screens = workspace.screens;
    const under = workspace.screenAt(pointer);
    const active = workspace.activeWindow;
    callDBus(SERVICE, PATH, INTERFACE, "ShortcutActivated", JSON.stringify({
        pointer: [Math.round(pointer.x), Math.round(pointer.y)],
        output: Math.max(0, screens.findIndex(s => under && s.name === under.name)),
        outputs: outputs(),
        window: isSource(active) ? {
            id: text(active.internalId),
            app_id: text(active.desktopFileName),
            resource_class: text(active.resourceClass),
            frame: rect(active.frameGeometry),
        } : null,
    }));
}

// The service is D-Bus activatable: a report to a quit app would start it again.
function tellRunning(method, ...args) {
    callDBus("org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus", "NameHasOwner", SERVICE,
        running => {
            if (running) {
                callDBus(SERVICE, PATH, INTERFACE, method, ...args);
            }
        });
}

// Three empty strings: nothing that can be pasted into is active.
function reportActive(window) {
    const source = isSource(window);
    const id = source ? text(window.internalId) : "";
    const appId = source ? text(window.desktopFileName) : "";
    const resourceClass = source ? text(window.resourceClass) : "";
    tellRunning("ActiveWindowChanged", id, appId, resourceClass);
}

// The popup opened from the panel icon comes without a press, so the app is told the work areas ahead.
let toldOutputs = "";
function reportOutputs() {
    const now = JSON.stringify(outputs());
    if (now !== toldOutputs) {
        toldOutputs = now;
        tellRunning("OutputsChanged", now);
    }
}

// KWin has no signal for a work area: it follows a panel's own changes, a moment after them (C-115).
const settle = new QTimer();
settle.singleShot = true;
settle.interval = 200;
settle.timeout.connect(reportOutputs);
function outputsMayChange() {
    settle.start();
}
function followPanel(window) {
    if (window.dock) {
        window.frameGeometryChanged.connect(outputsMayChange);
        outputsMayChange();
    }
}

callDBus(SERVICE, PATH, INTERFACE, "Hello", PROTOCOL);
registerShortcut("coppy-popup", "Coppy: Open the popup", "Alt+V", press);
workspace.windowActivated.connect(reportActive);
reportActive(workspace.activeWindow);
workspace.stackingOrder.forEach(followPanel);
workspace.windowAdded.connect(followPanel);
workspace.windowRemoved.connect(outputsMayChange);
workspace.screensChanged.connect(outputsMayChange);
workspace.virtualScreenGeometryChanged.connect(outputsMayChange);
workspace.currentDesktopChanged.connect(outputsMayChange);
reportOutputs();
