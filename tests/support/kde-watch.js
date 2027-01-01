// Reports the popup's layer surface and the active window to `kde-input watch` (TASK-5.2.2's checks only).
function report(event, window) {
    const g = window ? window.frameGeometry : null;
    callDBus("org.example.CoppyWatch", "/", "org.example.CoppyWatch1", "Report", JSON.stringify({
        event, at: Date.now(),
        app: window ? String(window.resourceClass) : "", layer: window ? window.layer : -1,
        normal: Boolean(window && window.normalWindow),
        frame: g ? [g.x, g.y, g.width, g.height] : null,
    }));
}
function follow(window) {
    report("added", window);
    window.frameGeometryChanged.connect(() => report("moved", window));
}
workspace.windowAdded.connect(follow);
workspace.windowRemoved.connect(window => report("removed", window));
workspace.windowActivated.connect(window => report("active", window));
workspace.stackingOrder.forEach(follow);
report("active", workspace.activeWindow);
