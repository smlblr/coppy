// Spike S3 — which paste key works in which app? (TASK-0.3.4; PROJECT-PLAN §2.5, §5.8.)
//
// The extension pastes by synthesising a keystroke through a Clutter virtual keyboard (PROJECT-PLAN
// §2.4: created once in enable(), destroyed in disable()). Names read from the installed GNOME
// Shell 50.1 / Mutter 50: `Clutter.VirtualInputDevice.notify_keyval(time, keyval, state)`,
// `Clutter.KeyState.PRESSED/RELEASED`, `Clutter.KEY_Insert = 65379`, `Clutter.KEY_Shift_L`,
// `Clutter.KEY_Control_L`, and `Main.inputMethod._purpose` (the GNOME 50 equivalent of a
// `content_purpose` accessor — `js/misc/inputMethod.js` stores it there).
import Clutter from 'gi://Clutter';
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import Shell from 'gi://Shell';

import * as Main from 'resource:///org/gnome/shell/ui/main.js';

const COMBOS = {
    'shift-insert': [Clutter.KEY_Shift_L, Clutter.KEY_Insert],
    'ctrl-shift-insert': [Clutter.KEY_Control_L, Clutter.KEY_Shift_L, Clutter.KEY_Insert],
    'ctrl-v': [Clutter.KEY_Control_L, Clutter.KEY_v],
    'ctrl-shift-v': [Clutter.KEY_Control_L, Clutter.KEY_Shift_L, Clutter.KEY_v],
    // Bare keys the scripted terminal check needs to finish a `cat`.
    return: [Clutter.KEY_Return],
    'ctrl-d': [Clutter.KEY_Control_L, Clutter.KEY_d],
};

export default class S3Paste {
    constructor() {
        this._keyboard = null;
    }

    get interface() {
        return {
            S3Send: combo => this.send(combo),
            S3Focused: () => this.focused(),
            S3Windows: () => this.windows(),
            S3Screenshot: path => this.screenshot(path),
        };
    }

    destroy() {
        this._keyboard = null;
    }

    _device() {
        if (!this._keyboard) {
            const seat = Clutter.get_default_backend().get_default_seat();
            this._keyboard = seat.create_virtual_device(Clutter.InputDeviceType.KEYBOARD_DEVICE);
        }
        return this._keyboard;
    }

    /** Press and release one named combo into whatever window has focus. */
    send(combo) {
        const keys = COMBOS[combo];
        if (!keys)
            throw new Error(`unknown combo ${combo}`);
        const device = this._device();
        const time = Clutter.get_current_event_time() || Math.floor(GLib.get_monotonic_time() / 1000);
        for (const key of keys)
            device.notify_keyval(time, key, Clutter.KeyState.PRESSED);
        for (const key of [...keys].reverse())
            device.notify_keyval(time, key, Clutter.KeyState.RELEASED);
        return `s3 sent combo=${combo} keys=${keys.join(',')} ${this._focus()}`;
    }

    focused() {
        return `s3 focused ${this._focus()}`;
    }

    /** Every window the compositor knows — the matrix's own view of what started. */
    windows() {
        const windows = global.display.list_all_windows();
        const parts = windows.map(
            win =>
                `${win.get_gtk_application_id() ?? ''}|${win.get_wm_class() ?? ''}|` +
                `${win.get_title() ?? ''}|purpose=${win === global.display.focus_window ? Main.inputMethod._purpose ?? -1 : ''}`
        );
        return `s3 windows=${parts.join(' ; ')}`;
    }

    _focus() {
        const win = global.display.focus_window;
        if (!win)
            return 'window=none';
        return (
            `app_id=${win.get_gtk_application_id() ?? ''} ` +
            `sandboxed=${win.get_sandboxed_app_id() ?? ''} ` +
            `wm_class=${win.get_wm_class() ?? ''} title=${win.get_title() ?? ''} ` +
            `content_purpose=${Main.inputMethod._purpose ?? -1}`
        );
    }

    /**
     * Start a stage screenshot into `path`. The runner waits for the file: a GJS D-Bus method
     * cannot return after an async completion (TASK-0.3.3's measurement).
     */
    screenshot(path) {
        const shooter = new Shell.Screenshot();
        shooter.screenshot(false, (source, result) => {
            try {
                const stream = source.screenshot_finish(result);
                const file = Gio.File.new_for_path(path);
                const out = file.replace(null, false, Gio.FileCreateFlags.REPLACE_DESTINATION, null);
                out.splice(
                    stream,
                    Gio.OutputStreamSpliceFlags.CLOSE_SOURCE | Gio.OutputStreamSpliceFlags.CLOSE_TARGET,
                    null
                );
                console.log(`s3 screenshot written=${path}`);
            } catch (error) {
                console.log(`s3 screenshot error=${error.message}`);
            }
        });
        return `s3 screenshot started=${path}`;
    }
}
