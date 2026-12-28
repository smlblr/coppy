import Clutter from 'gi://Clutter';
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import Meta from 'gi://Meta';
import Shell from 'gi://Shell';
import St from 'gi://St';
import system from 'system';
import * as Config from 'resource:///org/gnome/shell/misc/config.js';
import * as Main from 'resource:///org/gnome/shell/ui/main.js';
import * as PopupMenu from 'resource:///org/gnome/shell/ui/popupMenu.js';
import {Extension} from 'resource:///org/gnome/shell/extensions/extension.js';

const BUS_NAME = 'io.github.smlblr.CoppyTestSource';
const OBJECT_PATH = '/io/github/smlblr/CoppyTestSource';
const PRODUCT_UUID = 'coppy@smlblr.github.io';
const POPUP_TITLE = 'coppy-popup';
const SAMPLE_LIMIT = 20000;
const INTERFACE_XML = `<node>
  <interface name="io.github.smlblr.CoppyTestSource1">
    <method name="SetText">
      <arg name="mime" type="s" direction="in"/>
      <arg name="text" type="s" direction="in"/>
    </method>
    <method name="SetFile">
      <arg name="mime" type="s" direction="in"/>
      <arg name="path" type="s" direction="in"/>
    </method>
    <method name="ClipboardMimetypes">
      <arg name="mimetypes" type="as" direction="out"/>
    </method>
    <method name="ReadClipboard">
      <arg name="mime" type="s" direction="in"/>
      <arg name="bytes" type="ay" direction="out"/>
    </method>
    <method name="SetPrimaryText">
      <arg name="text" type="s" direction="in"/>
    </method>
    <method name="StartFrameProbe"/>
    <method name="StopFrameProbe">
      <arg name="intervals_ms" type="ad" direction="out"/>
    </method>
    <method name="TriggerShortcut">
      <arg name="t0_us" type="x" direction="out"/>
    </method>
    <method name="ShortcutActionMode">
      <arg name="mode" type="u" direction="out"/>
    </method>
    <method name="ArmPopupObserver"/>
    <method name="PopupObserverReport">
      <arg name="report" type="s" direction="out"/>
    </method>
    <method name="WarpPointer">
      <arg name="x" type="i" direction="in"/>
      <arg name="y" type="i" direction="in"/>
      <arg name="position" type="s" direction="out"/>
    </method>
    <method name="DragPopup">
      <arg name="dx" type="i" direction="in"/>
      <arg name="dy" type="i" direction="in"/>
      <arg name="result" type="s" direction="out"/>
    </method>
    <method name="DoubleClickAt">
      <arg name="x" type="i" direction="in"/>
      <arg name="y" type="i" direction="in"/>
      <arg name="result" type="s" direction="out"/>
    </method>
    <method name="DragAt">
      <arg name="x" type="i" direction="in"/>
      <arg name="y" type="i" direction="in"/>
      <arg name="dx" type="i" direction="in"/>
      <arg name="dy" type="i" direction="in"/>
      <arg name="result" type="s" direction="out"/>
    </method>
    <method name="Layout">
      <arg name="layout" type="s" direction="out"/>
    </method>
    <method name="Screenshot">
      <arg name="path" type="s" direction="in"/>
    </method>
    <method name="MoveWindow">
      <arg name="title" type="s" direction="in"/>
      <arg name="x" type="i" direction="in"/>
      <arg name="y" type="i" direction="in"/>
    </method>
    <method name="CloseWhenResized">
      <arg type="s" direction="in" name="title"/>
      <arg type="i" direction="in" name="height"/>
    </method>
    <method name="LeaveOverview"/>
    <method name="TapShift"/>
    <method name="FocusWindow">
      <arg name="title" type="s" direction="in"/>
    </method>
    <method name="WindowListed">
      <arg name="title" type="s" direction="in"/>
      <arg name="listed" type="b" direction="out"/>
    </method>
    <method name="WindowApps">
      <arg name="apps" type="s" direction="out"/>
    </method>
    <method name="SimulateInputPurpose">
      <arg name="clutter_purpose" type="u" direction="in"/>
      <arg name="focused" type="b" direction="in"/>
    </method>
    <method name="PanelState">
      <arg name="state" type="s" direction="out"/>
    </method>
    <method name="PanelClick">
      <arg name="button" type="u" direction="in"/>
      <arg name="result" type="s" direction="out"/>
    </method>
    <method name="PanelMenuActivate">
      <arg name="index" type="i" direction="in"/>
    </method>
    <method name="Collect"/>
    <method name="ForgetAppPid">
      <arg name="was_known" type="b" direction="out"/>
    </method>
  </interface>
</node>`;

/// The product's `compat.defaultSeat`, repeated: this extension is installed without the product's files.
function defaultSeat() {
    const backend = typeof Clutter.get_default_backend === 'function'
        ? Clutter.get_default_backend()
        : global.stage.get_context().get_backend();
    return backend.get_default_seat();
}

export default class CoppyTestSourceExtension extends Extension {
    enable() {
        // Harness-only guard: refuse to start unless running under the test harness (TASK-1.3.1).
        if (!GLib.getenv('COPPY_SHELL_LOG')) {
            console.log('coppy-test-source: COPPY_SHELL_LOG unset, refusing enable');
            return;
        }

        // On a headless 46 or 48 no client is told it has the keyboard focus, and one that is not cannot set the
        // clipboard, until the seat has a virtual keyboard of its own (TASK-4.3.3).
        if (Number.parseInt(Config.PACKAGE_VERSION) < 50) {
            this._keyboard = defaultSeat()
                .create_virtual_device(Clutter.InputDeviceType.KEYBOARD_DEVICE);
        }

        this._source = null;
        this._primarySource = null;
        this._actor = null;
        this._paintId = 0;
        this._lastPaintUs = 0;
        this._intervalsMs = [];
        this._pointer = null;
        this._observe = null;
        this._observeCreatedId = 0;
        this._observeAppStateId = 0;

        this._impl = {
            SetText: (mime, text) => {
                this._source = Meta.SelectionSourceMemory.new(mime, new GLib.Bytes(text));
                if (this._paintId) {
                    this._lastPaintUs = GLib.get_monotonic_time();
                    this._intervalsMs = [];
                }
                global.display.get_selection().set_owner(Meta.SelectionType.SELECTION_CLIPBOARD, this._source);
            },
            SetFile: (mime, path) => {
                const [ok, contents] = GLib.file_get_contents(path);
                if (!ok)
                    throw new Error(`Failed to read fixture: ${path}`);
                this._source = Meta.SelectionSourceMemory.new(mime, new GLib.Bytes(contents));
                if (this._paintId) {
                    this._lastPaintUs = GLib.get_monotonic_time();
                    this._intervalsMs = [];
                }
                global.display.get_selection().set_owner(Meta.SelectionType.SELECTION_CLIPBOARD, this._source);
            },
            // The shell's own view of the clipboard: a headless client sees no offers (TASK-2.4.1).
            ClipboardMimetypes: () => {
                return global.display.get_selection().get_mimetypes(Meta.SelectionType.SELECTION_CLIPBOARD);
            },
            ReadClipboardAsync: ([mime], invocation) => {
                const stream = Gio.MemoryOutputStream.new_resizable();
                global.display.get_selection().transfer_async(
                    Meta.SelectionType.SELECTION_CLIPBOARD, mime, -1, stream, null,
                    (selection, res) => {
                        try {
                            selection.transfer_finish(res);
                            stream.close(null);
                            const data = stream.steal_as_bytes().get_data() ?? new Uint8Array();
                            invocation.return_value(new GLib.Variant('(ay)', [data]));
                        } catch (e) {
                            invocation.return_dbus_error('org.freedesktop.DBus.Error.Failed', e.message);
                        }
                    });
            },
            SetPrimaryText: text => {
                this._primarySource = Meta.SelectionSourceMemory.new('text/plain', new GLib.Bytes(text));
                global.display.get_selection().set_owner(Meta.SelectionType.SELECTION_PRIMARY, this._primarySource);
            },
            StartFrameProbe: () => {
                this._startFrameProbe();
            },
            StopFrameProbe: () => {
                return this._stopFrameProbe();
            },
            // A headless shell delivers no keyvals (MEMORY trap): fire the binding's handler.
            TriggerShortcut: () => {
                const extension = Main.extensionManager.lookup(PRODUCT_UUID);
                if (!extension?.stateObj)
                    throw new Error('coppy extension is not running');
                // The §14 shortcut row starts here, on the shell's monotonic clock (TASK-2.4.2).
                const t0 = GLib.get_monotonic_time();
                extension.stateObj._onShortcut();
                return t0;
            },
            // FocusTarget's identity fallback runs only while the app's pid lookup is in flight
            // (TASK-3.1.1-R1): put the product extension back in that state.
            ForgetAppPid: () => {
                const extension = Main.extensionManager.lookup(PRODUCT_UUID);
                if (!extension?.stateObj)
                    throw new Error('coppy extension is not running');
                const wasKnown = extension.stateObj._appPid !== null;
                extension.stateObj._appPid = null;
                return wasKnown;
            },
            ShortcutActionMode: () => {
                return Main.wm._allowedKeybindings['popup-shortcut'] ?? 0;
            },
            ArmPopupObserver: () => {
                this._armPopupObserver();
            },
            PopupObserverReport: () => {
                return this._popupObserverReport();
            },
            WarpPointer: (x, y) => {
                return this._warpPointer(x, y);
            },
            DragPopup: (dx, dy) => {
                return this._dragPopup(dx, dy);
            },
            DragAt: (x, y, dx, dy) => this._dragFrom(x, y, dx, dy),
            DoubleClickAt: (x, y) => this._doubleClickAt(x, y),
            Layout: () => {
                return this._layout();
            },
            PanelState: () => this._panelState(),
            PanelClick: button => this._panelClick(button),
            PanelMenuActivate: index => this._panelMenuActivate(index),
            // The composited screen at the monitor's own scale: what a person would see (M2 gate 11).
            ScreenshotAsync: ([path], invocation) => {
                const stream = Gio.File.new_for_path(path).replace(null, false, Gio.FileCreateFlags.NONE, null);
                new Shell.Screenshot().screenshot(false, stream, (shooter, res) => {
                    try {
                        shooter.screenshot_finish(res);
                        stream.close(null);
                        invocation.return_value(null);
                    } catch (e) {
                        invocation.return_dbus_error('org.freedesktop.DBus.Error.Failed', e.message);
                    }
                });
            },
            MoveWindow: (title, x, y) => {
                const window = global.display.list_all_windows()
                    .find(win => win.get_title() === title);
                if (!window)
                    throw new Error(`no window titled ${title}`);
                window.move_frame(true, x, y);
            },
            // TASK-2.2.1-R6: a window of the app that is not the popup stays in the window lists.
            WindowListed: (title) => {
                const window = global.display.list_all_windows()
                    .find(win => win.get_title() === title);
                if (!window)
                    throw new Error(`no window titled ${title}`);
                return !window.is_skip_taskbar();
            },
            // TASK-3.3.1-R1: the app the dock shows for each window, as `title|wm_class|app id`
            // lines; a window the shell cannot match gets a `window:` app and the generic icon.
            WindowApps: () => {
                const tracker = Shell.WindowTracker.get_default();
                return global.display.list_all_windows()
                    .map(win => `${win.get_title()}|${win.get_wm_class()}|${tracker.get_window_app(win)?.get_id() ?? ''}` +
                        `|id=${win.get_id()}|listed=${!win.is_skip_taskbar()}|focus=${win.has_focus()}` +
                        `|focus_app=${tracker.focus_app?.get_id() ?? ''}`)
                    .join('\n');
            },
            // C-092: the popup closes a few ms after it resizes to `height`, inside the extension's 50 ms settle.
            CloseWhenResized: (title, height) => {
                const window = global.display.list_all_windows()
                    .find(win => win.get_title() === title);
                if (!window)
                    throw new Error(`no window titled ${title}`);
                const id = window.connect('size-changed', () => {
                    if (window.get_frame_rect().height !== height)
                        return;
                    window.disconnect(id);
                    window.delete(global.get_current_time());
                });
            },
            // A headless shell can start in the overview, which keeps the keyboard from every window (C-091).
            LeaveOverview: () => {
                Main.overview.hide();
            },
            // A client that never saw a key or a button has no serial for its clipboard writes: Mutter drops
            // the second one when GTK 4.24 sends it before it destroys the first (C-091).
            TapShift: () => {
                this._keyboard ??= defaultSeat()
                    .create_virtual_device(Clutter.InputDeviceType.KEYBOARD_DEVICE);
                const now = GLib.get_monotonic_time();
                this._keyboard.notify_keyval(now, Clutter.KEY_Shift_L, Clutter.KeyState.PRESSED);
                this._keyboard.notify_keyval(now + 1000, Clutter.KEY_Shift_L, Clutter.KeyState.RELEASED);
            },
            FocusWindow: (title) => {
                // Sloppy-focus hover is unreliable in a headless shell; focus the window directly
                // so `global.display.focus_window` is deterministic at TriggerShortcut time.
                const window = global.display.list_all_windows()
                    .find(win => win.get_title() === title);
                if (!window)
                    throw new Error(`no window titled ${title}`);
                // CURRENT_TIME: `global.get_current_time()` is the last input event's, older than a window
                // created since, and 48 then refuses the activation as focus stealing (TASK-4.3.3).
                window.activate(Meta.CURRENT_TIME);
            },
            SimulateInputPurpose: (clutterPurpose, focused) => {
                // Runs the shell's own Clutter→IBus purpose mapping (C-019), which no headless
                // client triggers; `focused` stands in for a text-input context.
                Main.inputMethod.vfunc_update_content_purpose(clutterPurpose);
                Main.inputMethod._currentFocus = focused ? global.stage : null;
            },
            // Measurement aid (TASK-3.1.1): GJS collects lazily, so a replaced 1 MiB selection
            // source reads as a leak in VmRSS until this runs. Retention is the real question.
            Collect: () => {
                system.gc();
            },
        };

        this._dbus = Gio.DBusExportedObject.wrapJSObject(INTERFACE_XML, this._impl);
        this._dbus.export(Gio.DBus.session, OBJECT_PATH);

        this._nameId = Gio.bus_own_name_on_connection(
            Gio.DBus.session,
            BUS_NAME,
            Gio.BusNameOwnerFlags.NONE,
            null,
            () => console.log('coppy-test-source: bus name lost')
        );
    }

    disable() {
        this._keyboard = null;
        this._stopFrameProbe();
        this._releaseClipboard();
        this._releasePrimary();
        this._stopPopupObserver();

        if (this._nameId) {
            Gio.bus_unown_name(this._nameId);
            this._nameId = null;
        }
        if (this._dbus) {
            this._dbus.unexport();
            this._dbus = null;
        }
        this._impl = null;
    }

    /// The product's panel button as the check sees it (TASK-3.2.4-R3): how many actors carry its
    /// accessible name, whether its menu is open, the row labels, the checked row and the icon.
    _panelState() {
        const named = actor => (actor.accessible_name === 'Coppy' ? 1 : 0) +
            actor.get_children().reduce((sum, child) => sum + named(child), 0);
        const count = named(Main.panel);
        const button = Main.panel.statusArea['coppy'];
        if (!button)
            return `count=${count} ; exists=false`;
        const rows = button.menu._getMenuItems().filter(item => item.label && item.label.text !== '');
        const box = button.get_first_child();
        const icon = box?.get_first_child();
        const label = box?.get_last_child();
        return `count=${count} ; exists=true ; open=${button.menu.isOpen} ; ` +
            `items=${rows.map(item => item.label.text).join('|')} ; ` +
            `checked=${rows.map(item => item._ornament === PopupMenu.Ornament.CHECK ? 1 : 0).join('')} ; ` +
            `aligned=${rows.every(item => item._ornament !== PopupMenu.Ornament.HIDDEN) ? 1 : 0} ; ` +
            `icon=${icon?.icon_name ?? ''} ; label=${label?.visible ? label.text : ''} ; ` +
            `width=${button.get_width()} ; icon_width=${icon?.get_width() ?? 0}`;
    }

    /// A real press and release at the button's centre; the button is Clutter's number.
    _panelClick(button) {
        const target = Main.panel.statusArea['coppy'];
        if (!target)
            return 'no-button';
        const [x, y] = target.get_transformed_position();
        const cx = Math.round(x + target.get_width() / 2);
        const cy = Math.round(y + target.get_height() / 2);
        this._warpPointer(cx, cy);
        this._flush(60);
        const device = this._pointerDevice();
        const time = global.get_current_time();
        device.notify_button(time, button, Clutter.ButtonState.PRESSED);
        this._flush(80);
        device.notify_button(time + 80, button, Clutter.ButtonState.RELEASED);
        this._flush(200);
        return `at=${cx},${cy}`;
    }

    _panelMenuActivate(index) {
        const rows = Main.panel.statusArea['coppy'].menu._getMenuItems().filter(item => item.label && item.label.text !== '');
        rows[index].activate(Clutter.get_current_event());
        this._flush(100);
    }

    _pointerDevice() {
        if (!this._pointer) {
            const seat = defaultSeat();
            this._pointer = seat.create_virtual_device(Clutter.InputDeviceType.POINTER_DEVICE);
        }
        return this._pointer;
    }

    /// Move the pointer; the immediate readback is stale (MEMORY trap), so warp as S1 did.
    _warpPointer(x, y) {
        const seat = defaultSeat();
        this._pointerDevice().notify_absolute_motion(global.get_current_time(), x, y);
        let [px, py] = global.get_pointer();
        if (Math.abs(px - x) > 1 || Math.abs(py - y) > 1) {
            seat.warp_pointer(x, y);
            [px, py] = global.get_pointer();
        }
        return `${px},${py}`;
    }

    /// Watch the next created window until its actor's first frame — the zero-jump evidence.
    _armPopupObserver() {
        this._stopPopupObserver();
        this._observe = {firstFrame: null, firstFrameUs: 0, identity: '', window: null, appEvents: 0, appStates: [], shown: false};
        // TASK-2.2.1-R6: an app entering the shell's app list is what the dash draws and then removes.
        this._observeAppStateId = Shell.AppSystem.get_default().connect('app-state-changed', (_system, app) => {
            if (this._observe) {
                this._observe.appEvents++;
                this._observe.appStates.push(`${app.get_id()}:${app.state}:${app.get_windows().length}:shown=${this._observe.shown ? 1 : 0}`);
            }
        });
        this._observeCreatedId = global.display.connect('window-created', (_display, window) => {
            if (!this._observe || this._observe.window || window.is_override_redirect())
                return;
            const actor = window.get_compositor_private();
            if (!actor)
                return;
            this._observe.window = window;
            // C-075: how the window leaves — unmanaged (the shell's destroy effect runs) or only hidden —
            // and the actor's transform halfway through the 160 ms close.
            window.connect('unmanaging', () => {
                if (!this._observe)
                    return;
                this._observe.closePath = 'unmanaged';
                GLib.timeout_add(GLib.PRIORITY_DEFAULT, 80, () => {
                    if (this._observe)
                        this._observe.closeXform = this._xform(actor);
                    return GLib.SOURCE_REMOVE;
                });
            });
            actor.connect('hide', () => {
                if (this._observe && !this._observe.closePath)
                    this._observe.closePath = 'hidden';
            });
            window.connect('shown', () => {
                if (this._observe)
                    this._observe.shown = true;
            });
            const frameId = actor.connect('first-frame', () => {
                actor.disconnect(frameId);
                if (!this._observe)
                    return;
                this._observe.firstFrameUs = GLib.get_monotonic_time();
                const rect = window.get_frame_rect();
                const appId = window.get_gtk_application_id?.() ||
                    window.get_sandboxed_app_id?.() || '';
                this._observe.firstFrame = `${rect.x},${rect.y},${rect.width}x${rect.height}`;
                // What the first painted frame looked like: a slide-in starts transparent and
                // raised, the stock map effect starts small and pivoted at the bottom edge.
                this._observe.firstXform = this._xform(actor);
                this._observe.identity = `${appId}|${window.get_wm_class() ?? ''}|${window.get_title() ?? ''}`;
            });
        });
    }

    _stopPopupObserver() {
        if (this._observeAppStateId) {
            Shell.AppSystem.get_default().disconnect(this._observeAppStateId);
            this._observeAppStateId = 0;
        }
        if (this._observeCreatedId) {
            global.display.disconnect(this._observeCreatedId);
            this._observeCreatedId = 0;
        }
        this._observe = null;
    }

    /// `opacity,scale_x,scale_y,translation_y,pivot_y` of a window actor.
    _xform(actor) {
        if (!actor)
            return 'none';
        const [, pivotY] = actor.get_pivot_point();
        return `${actor.opacity},${actor.scale_x.toFixed(2)},${actor.scale_y.toFixed(2)},${Math.round(actor.translation_y)},${pivotY}`;
    }

    _popupObserverReport() {
        if (this._observe?.closePath)
            return `close=${this._observe.closePath} close_xform=${this._observe.closeXform ?? 'none'}`;
        if (!this._observe?.window)
            return 'no-window';
        const rect = this._observe.window.get_frame_rect();
        return `first_frame=${this._observe.firstFrame ?? 'none'} ` +
            `first_xform=${this._observe.firstXform ?? 'none'} ` +
            `settled_xform=${this._xform(this._observe.window.get_compositor_private())} ` +
            `first_frame_us=${this._observe.firstFrameUs} window_id=${this._observe.window.get_id()} ` +
            `later=${rect.x},${rect.y},${rect.width}x${rect.height} ` +
            `skip_taskbar=${this._observe.window.is_skip_taskbar()} ` +
            `app_events=${this._observe.appEvents} app_states=${this._observe.appStates.join(',') || '-'} ` +
            `identity=${this._observe.identity}`;
    }

    /// A real grab through the compositor: a virtual pointer press, motion, release. The
    /// extension never emits PopupMoved itself, so Mutter's `grab-op-end` is what is asserted.
    /// Each step runs the main context, or the compositor processes press and release out of order.
    _dragPopup(dx, dy) {
        const window = global.display.list_all_windows()
            .find(win => win.get_title() === POPUP_TITLE);
        if (!window)
            throw new Error('no coppy-popup window');
        const frame = window.get_frame_rect();
        // The empty start of a header bar (stand-in client) and the popup's title label: both drag
        // the window, where the popup's centre is its search field.
        return this._dragFrom(frame.x + 20, frame.y + 10, dx, dy);
    }

    /// A held press at (startX, startY) moved by (dx, dy) at a human pace, then released.
    _dragFrom(startX, startY, dx, dy) {
        const device = this._pointerDevice();
        const time = global.get_current_time();
        this._warpPointer(startX, startY);
        this._flush(20);

        device.notify_button(time, 1, Clutter.ButtonState.PRESSED);
        // Held and moved at a human pace: GTK asks for the move only after its drag threshold, and
        // Mutter ignores a move request that arrives after the release (check-popup.sh flaked).
        this._flush(100);
        for (let step = 1; step <= 16; step++) {
            device.notify_absolute_motion(
                time + 100 + step * 20,
                startX + Math.round(dx * step / 16),
                startY + Math.round(dy * step / 16)
            );
            this._flush(30);
        }
        this._flush(150);
        device.notify_button(time + 700, 1, Clutter.ButtonState.RELEASED);
        this._flush(50);
        return `start=${startX},${startY} end=${startX + dx},${startY + dy}`;
    }

    /// Two real primary clicks 120 ms apart at (x, y): GTK hands a titlebar double click to the
    /// compositor, so only a press through Mutter shows what it does.
    _doubleClickAt(x, y) {
        const device = this._pointerDevice();
        this._warpPointer(x, y);
        this._flush(50);
        for (let click = 0; click < 2; click++) {
            const time = global.get_current_time();
            device.notify_button(time, 1, Clutter.ButtonState.PRESSED);
            this._flush(30);
            device.notify_button(time + 30, 1, Clutter.ButtonState.RELEASED);
            this._flush(90);
        }
        this._flush(300);
        return `at=${x},${y}`;
    }

    _flush(milliseconds) {
        const context = GLib.MainContext.default();
        const end = GLib.get_monotonic_time() + milliseconds * 1000;
        while (GLib.get_monotonic_time() < end) {
            while (context.pending())
                context.iteration(false);
            GLib.usleep(2000);
        }
        while (context.pending())
            context.iteration(false);
    }

    /// The logical monitor layout and the current pointer/focus, for the check's own assertions.
    _layout() {
        const parts = [];
        const monitors = Main.layoutManager.monitors;
        for (let i = 0; i < monitors.length; i++) {
            const m = monitors[i];
            const work = Main.layoutManager.getWorkAreaForMonitor(i);
            parts.push(`monitor=${i}:${m.x},${m.y},${m.width},${m.height},scale=${global.display.get_monitor_scale(i)}`);
            parts.push(`work=${i}:${work.x},${work.y},${work.width},${work.height}`);
        }
        const [px, py] = global.get_pointer();
        parts.push(`pointer=${px},${py}`);
        parts.push(`pointer_monitor=${global.display.get_current_monitor()}`);
        const focus = global.display.focus_window;
        const focusText = focus
            ? `${focus.get_gtk_application_id?.() ?? ''}|${focus.get_wm_class() ?? ''}|${focus.get_title() ?? ''}`
            : 'none';
        parts.push(`focus=${focusText}`);
        for (const window of global.display.list_all_windows()) {
            const rect = window.get_frame_rect();
            parts.push(
                `window=${window.get_title() ?? ''}|${rect.x},${rect.y},${rect.width}x${rect.height}` +
                `|${window.get_gtk_application_id?.() ?? ''}|${window.get_wm_class() ?? ''}`
            );
        }
        return parts.join(' ; ');
    }

    _startFrameProbe() {
        this._intervalsMs = [];
        if (!this._actor) {
            // Without continuous stage motion a headless shell never repaints (TASK-0.3.5, TASK-1.3.4).
            this._actor = new St.Widget({
                style: 'background-color: #ff0000;',
                width: 10,
                height: 10,
                x: 0,
                y: 0,
            });
            global.stage.add_child(this._actor);
            this._actor.ease({
                x: 600,
                duration: 1000,
                mode: Clutter.AnimationMode.LINEAR,
                repeatCount: -1,
                autoReverse: true,
            });
        }
        if (!this._paintId) {
            this._lastPaintUs = GLib.get_monotonic_time();
            this._paintId = global.stage.connect('after-paint', () => {
                const nowUs = GLib.get_monotonic_time();
                const deltaMs = (nowUs - this._lastPaintUs) / 1000.0;
                this._lastPaintUs = nowUs;
                if (this._intervalsMs.length < SAMPLE_LIMIT)
                    this._intervalsMs.push(deltaMs);
            });
        }
    }

    _stopFrameProbe() {
        if (this._paintId) {
            global.stage.disconnect(this._paintId);
            this._paintId = 0;
        }
        if (this._actor) {
            this._actor.destroy();
            this._actor = null;
        }
        const out = this._intervalsMs;
        this._intervalsMs = [];
        return out;
    }

    _releaseClipboard() {
        if (this._source) {
            global.display.get_selection().unset_owner(Meta.SelectionType.SELECTION_CLIPBOARD, this._source);
            this._source = null;
        }
    }

    _releasePrimary() {
        if (this._primarySource) {
            global.display.get_selection().unset_owner(Meta.SelectionType.SELECTION_PRIMARY, this._primarySource);
            this._primarySource = null;
        }
    }
}
