import Clutter from 'gi://Clutter';

// Every call whose shell API differs between GNOME majors lives here, chosen by what the shell has
// and not by its version number. shell-api-surface.txt marks each such symbol with the majors that
// have it; check-extension-surface.sh keeps extension.js from using one directly (TASK-4.3.2).

/// 46 and 48 only offer this through `Meta.WaylandClient` for a client the extension spawned, which
/// ADR-023 rules out: the popup stays in the dock and Alt+Tab there (C-067).
export function hideFromWindowList(window) {
    if (typeof window.hide_from_window_list === 'function')
        window.hide_from_window_list();
}

export function showInWindowList(window) {
    if (typeof window.show_in_window_list === 'function')
        window.show_in_window_list();
}

/// 51 removed `Clutter.get_default_backend`; 46's actors have no `get_context` to reach the backend by.
export function defaultSeat() {
    const backend = typeof Clutter.get_default_backend === 'function'
        ? Clutter.get_default_backend()
        : global.stage.get_context().get_backend();
    return backend.get_default_seat();
}

/// Left click → `primary`, middle → `middle`, right → the panel menu. 50's `PanelMenu.Button` opens
/// its menu from one stock click gesture (ADR-021); 46 and 48 open it from `vfunc_event` on every
/// button press, so there the `event` signal takes the press first and stops it (C-067).
export function connectPanelClicks(button, {primary, middle}) {
    if (typeof Clutter.ClickGesture === 'function') {
        button._clickGesture.required_button = Clutter.BUTTON_SECONDARY;
        const on = (required, handler) => {
            const gesture = new Clutter.ClickGesture({required_button: required});
            gesture.set_recognize_on_press(true);
            gesture.connect('recognize', handler);
            button.add_action(gesture);
        };
        on(Clutter.BUTTON_PRIMARY, primary);
        on(Clutter.BUTTON_MIDDLE, middle);
        return;
    }
    button.connect('event', (_actor, event) => {
        const type = event.type();
        if (type !== Clutter.EventType.BUTTON_PRESS && type !== Clutter.EventType.TOUCH_BEGIN)
            return Clutter.EVENT_PROPAGATE;
        const which = type === Clutter.EventType.TOUCH_BEGIN ? Clutter.BUTTON_PRIMARY : event.get_button();
        if (which === Clutter.BUTTON_PRIMARY)
            primary();
        else if (which === Clutter.BUTTON_MIDDLE)
            middle();
        else if (which === Clutter.BUTTON_SECONDARY)
            button.menu.toggle();
        return Clutter.EVENT_STOP;
    });
}
