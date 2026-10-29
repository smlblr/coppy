import Clutter from 'gi://Clutter';
import Gio from 'gi://Gio';
import GioUnix from 'gi://GioUnix';
import GLib from 'gi://GLib';
import IBus from 'gi://IBus';
import Meta from 'gi://Meta';
import Shell from 'gi://Shell';
import * as Config from 'resource:///org/gnome/shell/misc/config.js';
import * as Main from 'resource:///org/gnome/shell/ui/main.js';
import {Extension} from 'resource:///org/gnome/shell/extensions/extension.js';

import {clampToWorkArea, computePopupPosition, computeSlide, relativeAnchor} from './placement.js';
import {
    ACCESS_DENIED_ERROR,
    APP_BUS_NAME,
    BUS_NAME,
    FOCUS_TIMEOUT_MS,
    INTERFACE_XML,
    INVALID_ARGUMENT_ERROR,
    KEY_COMBOS,
    OBJECT_PATH,
    PASTE_SETTLE_MS,
    POPUP_TITLE,
    PRESENT_TIMEOUT_MS,
    PROTOCOL_VERSION,
    STALE_ERROR,
    TOO_LARGE_ERROR,
    TRANSFER_TIMEOUT_SECONDS,
    SerialCounter,
    TokenCounter,
    callerAllowed,
    focusTargetFor,
    fromCoppy,
    isTerminal,
    modifierWait,
    sendGate,
    pasteResult,
    shellVersion,
    validateKeyCombo,
    validatePresentRequest,
    validateSlideExtraWidth,
    validateWriteSelection,
    windowIdentity,
} from './protocol.js';

// How long the popup's size must hold after a change before it is re-clamped (TASK-2.2.1-R3):
// short enough to land before the first painted frame, long enough to see the last allocation.
const PLACEMENT_SETTLE_MS = 50;
// The re-clamp is for the opening only: a later size change is the preview widening, and the
// slide owns x then (TASK-2.2.1-R4).
const PLACEMENT_WATCH_MS = 1000;

const HELD_MODIFIERS = Clutter.ModifierType.SHIFT_MASK | Clutter.ModifierType.CONTROL_MASK |
    Clutter.ModifierType.MOD1_MASK | Clutter.ModifierType.SUPER_MASK | Clutter.ModifierType.MOD4_MASK;

// Outlives disable()/enable() (every screen lock): a token value is never reused within one shell
// process, so an app-side answer cached for a pre-lock token cannot match a new window.
const TOKENS = new TokenCounter();

export default class CoppyExtension extends Extension {
    enable() {
        this._serial = new SerialCounter();
        this._debugTiming = GLib.getenv('COPPY_DEBUG_TIMING') === '1';
        this._appOwner = null;
        this._appAlive = false;
        this._transfers = new Set();
        this._tokens = TOKENS;
        this._appPid = null;
        this._target = null;
        this._selectionSource = null;
        this._present = null;
        this._pasting = null;
        this._lastSlideSide = null;
        // One virtual keyboard for every paste, created once (§2.4; spike S3).
        this._keyboard = Clutter.get_default_backend().get_default_seat()
            .create_virtual_device(Clutter.InputDeviceType.KEYBOARD_DEVICE);

        this._impl = {
            get ProtocolVersion() {
                return PROTOCOL_VERSION;
            },
            get ShellVersion() {
                return shellVersion(Config.PACKAGE_VERSION);
            },
            ReadSelectionAsync: (params, invocation, fdList) => {
                this._handleReadSelectionAsync(params, invocation, fdList);
            },
            PresentPopupAsync: (params, invocation) => {
                this._handlePresentPopupAsync(params, invocation);
            },
            ReturnFocusAndPasteAsync: (params, invocation) => {
                this._handleReturnFocusAndPasteAsync(params, invocation);
            },
            TargetIsTerminalAsync: (params, invocation) => {
                this._handleTargetIsTerminalAsync(params, invocation);
            },
            SlidePopupAsync: (params, invocation) => {
                this._handleSlidePopupAsync(params, invocation);
            },
            FocusTargetAsync: (params, invocation) => {
                this._handleFocusTargetAsync(params, invocation);
            },
            WriteSelectionAsync: (params, invocation) => {
                this._handleWriteSelectionAsync(params, invocation);
            },
        };

        this._dbus = Gio.DBusExportedObject.wrapJSObject(INTERFACE_XML, this._impl);
        this._dbus.export(Gio.DBus.session, OBJECT_PATH);

        this._nameId = Gio.bus_own_name_on_connection(
            Gio.DBus.session,
            BUS_NAME,
            Gio.BusNameOwnerFlags.NONE,
            null,
            null,
            () => console.log('coppy: bridge name lost')
        );

        // Track unique owner for caller checks (ADR-005, C-003).
        this._appWatchId = Gio.bus_watch_name_on_connection(
            Gio.DBus.session,
            APP_BUS_NAME,
            Gio.BusNameWatcherFlags.NONE,
            (_conn, _name, nameOwner) => {
                this._appOwner = nameOwner;
                this._appPid = null;
                this._learnAppPid(nameOwner);
                this._setAppAlive(true);
            },
            () => {
                this._appOwner = null;
                this._appPid = null;
                this._setAppAlive(false);
            }
        );

        this._selection = global.display.get_selection();
        this._ownerChangedId = this._selection.connect(
            'owner-changed',
            (_sel, type, source) => this._onOwnerChanged(type, source)
        );

        // Normal mode only: a locked screen and modal shell dialogs do nothing (§5.10, §15 item 19).
        Main.wm.addKeybinding(
            'popup-shortcut',
            this.getSettings(),
            Meta.KeyBindingFlags.NONE,
            Shell.ActionMode.NORMAL,
            () => this._onShortcut()
        );
        this._grabOpEndId = global.display.connect(
            'grab-op-end',
            (_display, window, op) => this._onGrabOpEnd(window, op)
        );
    }

    disable() {
        Main.wm.removeKeybinding('popup-shortcut');
        if (this._grabOpEndId) {
            global.display.disconnect(this._grabOpEndId);
            this._grabOpEndId = null;
        }
        // A waiting PresentPopup caller must get its answer, not a vanished invocation.
        this._finishPresent('no-window');
        this._unwatchPlacementSize();
        // A waiting paste ends "timeout" before the keyboard goes (API-CONTRACT).
        this._finishPaste('timeout');
        this._clearTarget();
        this._selectionSource = null;
        this._tokens = null;
        this._lastSlideSide = null;
        if (this._keyboard) {
            this._keyboard.run_dispose();
            this._keyboard = null;
        }
        this._pasting = null;

        if (this._ownerChangedId) {
            this._selection.disconnect(this._ownerChangedId);
            this._ownerChangedId = null;
        }
        this._selection = null;

        if (this._appWatchId) {
            Gio.bus_unwatch_name(this._appWatchId);
            this._appWatchId = null;
        }
        this._appOwner = null;
        this._appAlive = false;

        this._cancelTransfers();
        this._transfers = null;
        this._serial?.reset();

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

    _setAppAlive(alive) {
        if (this._appAlive === alive)
            return;
        this._appAlive = alive;
        console.log(`coppy: app ${alive ? 'present' : 'gone'}`);
    }

    _onOwnerChanged(type, source) {
        if (type !== Meta.SelectionType.SELECTION_CLIPBOARD)
            return;

        const t0 = this._debugTiming ? GLib.get_monotonic_time() : 0;
        // A read of the previous owner can only answer stale bytes from now on.
        this._cancelTransfers();
        const serial = this._serial.next();
        const mimeTypes = source ? Array.from(this._selection.get_mimetypes(type) || []) : [];
        const isFromCoppy = fromCoppy(mimeTypes);

        let appId = '';
        let wmClass = '';
        const focusWindow = global.display.focus_window;
        if (focusWindow) {
            ({appId, wmClass} = windowIdentity(focusWindow));
        }

        this._dbus.emit_signal(
            'SelectionChanged',
            new GLib.Variant('(tsasssb)', [
                serial,
                'clipboard',
                mimeTypes,
                appId,
                wmClass,
                isFromCoppy,
            ])
        );

        if (this._debugTiming) {
            const dt = GLib.get_monotonic_time() - t0;
            console.log(`coppy: timing owner-changed serial=${serial} us=${dt}`);
        }
    }

    /**
     * The popup shortcut fired. Mints a token for the focused window (or re-emits the stored one
     * when the popup itself is focused, §5.10 — a second press means "next item" or "close").
     */
    _onShortcut() {
        const t0 = this._debugTiming ? GLib.get_monotonic_time() : 0;
        const focus = global.display.focus_window;
        let token = 0;
        let appId = '';
        let wmClass = '';

        if (focus && this._isPopup(focus)) {
            if (this._target)
                ({token, appId, wmClass} = this._target);
        } else if (focus) {
            token = this._tokens.next();
            ({appId, wmClass} = windowIdentity(focus));
            this._setTarget({token, window: focus, appId, wmClass});
        } else {
            // No window has focus: 0 is the only value that cannot later resolve to a window.
            this._clearTarget();
        }

        const [x, y] = global.get_pointer();
        this._dbus.emit_signal(
            'ShortcutActivated',
            new GLib.Variant('(uiiss)', [token, x, y, appId, wmClass])
        );
        if (this._debugTiming) {
            const dt = GLib.get_monotonic_time() - t0;
            console.log(`coppy: timing ShortcutActivated token=${token} us=${dt}`);
        }
    }

    /// Only the latest token is ever kept; a token resolves through this object, never a search.
    _setTarget(target) {
        this._clearTarget();
        target.unmanagedId = target.window.connect('unmanaged', () => {
            if (this._target === target)
                this._clearTarget();
        });
        this._target = target;
    }

    _clearTarget() {
        // A paste still waiting for the old target expires with it (API-CONTRACT: a newer token
        // expires the older one).
        this._finishPaste('timeout');
        if (this._target?.unmanagedId)
            this._target.window.disconnect(this._target.unmanagedId);
        this._target = null;
    }

    /// App id and title are client-chosen; the pid ties the window to the app name's owner, so
    /// another client cannot pass for the popup (Phase-2.2 security review, finding 3).
    _isPopup(window) {
        const {appId} = windowIdentity(window);
        return appId === APP_BUS_NAME && window.get_title() === POPUP_TITLE &&
            this._appPid !== null && window.get_pid() === this._appPid;
    }

    _learnAppPid(owner) {
        Gio.DBus.session.call(
            'org.freedesktop.DBus', '/org/freedesktop/DBus', 'org.freedesktop.DBus',
            'GetConnectionUnixProcessID', new GLib.Variant('(s)', [owner]),
            new GLib.VariantType('(u)'), Gio.DBusCallFlags.NONE, -1, null,
            (conn, res) => {
                try {
                    const [pid] = conn.call_finish(res).deepUnpack();
                    if (this._appOwner === owner)
                        this._appPid = pid;
                } catch (_) {}
            }
        );
    }

    _handlePresentPopupAsync(params, invocation) {
        const sender = invocation.get_sender();
        if (!callerAllowed(sender, this._appOwner)) {
            console.log('coppy: PresentPopup refused (not the app)');
            invocation.return_dbus_error(
                ACCESS_DENIED_ERROR,
                'Caller is not the unique owner of io.github.smlblr.Coppy'
            );
            return;
        }

        // wrapJSObject hands the arguments deep-unpacked: params[0] is the dict, its values
        // still GLib.Variants, which is what validatePresentRequest type-checks.
        const validation = validatePresentRequest(params[0]);
        if (!validation.ok) {
            invocation.return_dbus_error(
                INVALID_ARGUMENT_ERROR,
                `Invalid argument: ${validation.key}`
            );
            return;
        }

        // One request at a time (API-CONTRACT): the superseded request gets its answer too.
        this._finishPresent('no-window');

        // A second present while the popup is open: place the mapped window now. A window the
        // app created but Mutter has not shown yet has a 0×0 frame; placing it now is undone by
        // Mutter's own first placement, so it waits for `shown` (TASK-2.3.2-R2).
        const existing = global.display.list_all_windows().find(win => this._isPopup(win));
        const frame = existing?.get_frame_rect();
        if (existing && frame.width > 0 && frame.height > 0) {
            invocation.return_value(new GLib.Variant('(s)', [this._place(existing, validation.request)]));
            return;
        }

        this._armPresent(invocation, validation.request, existing ?? null);
    }

    _armPresent(invocation, request, pendingWindow = null) {
        const state = {
            invocation,
            request,
            windowCreatedId: 0,
            shownHandlers: [],
            timeoutId: 0,
        };
        const watch = window => {
            const shownId = window.connect('shown', () => {
                window.disconnect(shownId);
                state.shownHandlers = state.shownHandlers.filter(([, id]) => id !== shownId);
                if (this._present !== state || !this._isPopup(window))
                    return; // identity is empty before `shown` (S1, MEMORY trap) — decide here.
                // A transient surface like a menu: no dock entry, no Alt+Tab (TASK-2.2.1-R5).
                window.hide_from_window_list();
                const t0 = this._debugTiming ? GLib.get_monotonic_time() : 0;
                const result = this._place(window, state.request);
                if (this._debugTiming) {
                    const dt = GLib.get_monotonic_time() - t0;
                    console.log(`coppy: timing PresentPopup result=${result} us=${dt}`);
                }
                this._finishPresentState(state, result);
            });
            state.shownHandlers.push([window, shownId]);
        };
        state.windowCreatedId = global.display.connect('window-created', (_display, window) => {
            if (this._present !== state || window.is_override_redirect())
                return;
            watch(window);
        });
        if (pendingWindow)
            watch(pendingWindow);
        state.timeoutId = GLib.timeout_add(GLib.PRIORITY_DEFAULT, PRESENT_TIMEOUT_MS, () => {
            state.timeoutId = 0;
            if (this._present === state)
                this._finishPresentState(state, 'no-window');
            return GLib.SOURCE_REMOVE;
        });
        this._present = state;
    }

    /// Answer the pending request (or disarm it when there is none) — `disable()` uses this too.
    _finishPresent(result) {
        if (this._present)
            this._finishPresentState(this._present, result);
    }

    _finishPresentState(state, result) {
        this._disarmPresent(state);
        state.invocation.return_value(new GLib.Variant('(s)', [result]));
    }

    _disarmPresent(state) {
        if (state.windowCreatedId) {
            global.display.disconnect(state.windowCreatedId);
            state.windowCreatedId = 0;
        }
        for (const [window, id] of state.shownHandlers)
            window.disconnect(id);
        state.shownHandlers = [];
        if (state.timeoutId) {
            GLib.source_remove(state.timeoutId);
            state.timeoutId = 0;
        }
        if (state.boundId) {
            GLib.source_remove(state.boundId);
            state.boundId = 0;
        }
        if (this._present === state)
            this._present = null;
    }

    /// `move_frame(true, x, y)` on `shown` places the popup before its first painted frame (S1).
    _place(window, request) {
        const monitors = Main.layoutManager.monitors.map(m => ({
            x: m.x,
            y: m.y,
            width: m.width,
            height: m.height,
        }));
        const workAreas = monitors.map((_monitor, index) => {
            const work = Main.layoutManager.getWorkAreaForMonitor(index);
            return {x: work.x, y: work.y, width: work.width, height: work.height};
        });
        const frame = window.get_frame_rect();
        const targetFrame = this._target
            ? this._target.window.get_frame_rect()
            : null;
        const placement = computePopupPosition({
            ...request,
            pointer: global.get_pointer(),
            pointerMonitor: global.display.get_current_monitor(),
            monitors,
            workAreas,
            targetFrame: targetFrame
                ? {x: targetFrame.x, y: targetFrame.y, width: targetFrame.width, height: targetFrame.height}
                : null,
            frameWidth: frame.width,
            frameHeight: frame.height,
        });
        const {x, y} = placement;

        window.move_frame(true, x, y);
        this._lastSlideSide = null;
        this._preSlideX?.delete(window);
        Main.activateWindow(window);
        this._watchPlacementSize(window, placement, workAreas[placement.monitorIndex], {x, y});

        const landed = window.get_frame_rect();
        // ±1 absorbs fractional-scale rounding (§15 item 21: "degraded" means Mutter places it).
        return Math.abs(landed.x - x) <= 1 && Math.abs(landed.y - y) <= 1 ? 'ok' : 'degraded';
    }

    /**
     * A window that maps at 380 px and grows to 800 keeps the clamp the small frame earned, so
     * its footer lands off-screen (MC-22, 2026-07). Re-clamp from the same anchor with the size
     * the window finally has, once its size has held for `PLACEMENT_SETTLE_MS` (TASK-2.2.1-R3).
     */
    _watchPlacementSize(window, placement, workArea, placed) {
        this._unwatchPlacementSize();
        if (!workArea)
            return;
        const state = {window, sizeId: 0, timeoutId: 0, boundId: 0};
        state.boundId = GLib.timeout_add(GLib.PRIORITY_DEFAULT, PLACEMENT_WATCH_MS, () => {
            state.boundId = 0;
            if (this._placedWatch === state)
                this._unwatchPlacementSize();
            return GLib.SOURCE_REMOVE;
        });
        state.sizeId = window.connect('size-changed', () => {
            if (state.timeoutId)
                GLib.source_remove(state.timeoutId);
            state.timeoutId = GLib.timeout_add(GLib.PRIORITY_DEFAULT, PLACEMENT_SETTLE_MS, () => {
                state.timeoutId = 0;
                if (this._placedWatch !== state)
                    return GLib.SOURCE_REMOVE;
                const frame = window.get_frame_rect();
                if (frame.width <= 0 || frame.height <= 0)
                    return GLib.SOURCE_REMOVE;
                // The user may have moved the window in the meantime; only a size-driven
                // overflow is ours to correct.
                if (frame.x !== placed.x || frame.y !== placed.y) {
                    this._unwatchPlacementSize();
                    return GLib.SOURCE_REMOVE;
                }
                const {x, y} = clampToWorkArea(
                    placement.baseX, placement.baseY, frame.width, frame.height, workArea);
                if (x !== frame.x || y !== frame.y) {
                    window.move_frame(true, x, y);
                    if (this._debugTiming)
                        console.log(`coppy: placement re-clamp to ${x},${y}`);
                }
                this._unwatchPlacementSize();
                return GLib.SOURCE_REMOVE;
            });
        });
        this._placedWatch = state;
    }

    _unwatchPlacementSize() {
        const state = this._placedWatch;
        if (!state)
            return;
        this._placedWatch = null;
        if (state.timeoutId) {
            GLib.source_remove(state.timeoutId);
            state.timeoutId = 0;
        }
        if (state.sizeId) {
            state.window.disconnect(state.sizeId);
            state.sizeId = 0;
        }
    }

    _onGrabOpEnd(window, op) {
        if (!window || !this._isPopup(window))
            return;
        if (op !== Meta.GrabOp.MOVING && op !== Meta.GrabOp.KEYBOARD_MOVING)
            return;
        const frame = window.get_frame_rect();
        const workArea = Main.layoutManager.getWorkAreaForMonitor(window.get_monitor());
        const {relX, relY} = relativeAnchor(
            {x: frame.x, y: frame.y, width: frame.width, height: frame.height},
            workArea
        );
        this._dbus.emit_signal('PopupMoved', new GLib.Variant('(dd)', [relX, relY]));
    }

    /**
     * Re-activate the window behind the token, wait at most 500 ms for its focus-in, then press
     * and release the combo on the one virtual keyboard (API-CONTRACT §ReturnFocusAndPaste).
     */
    _handleReturnFocusAndPasteAsync(params, invocation) {
        const t0 = this._debugTiming ? GLib.get_monotonic_time() : 0;
        const sender = invocation.get_sender();
        if (!callerAllowed(sender, this._appOwner)) {
            console.log('coppy: ReturnFocusAndPaste refused (not the app)');
            invocation.return_dbus_error(
                ACCESS_DENIED_ERROR,
                'Caller is not the unique owner of io.github.smlblr.Coppy'
            );
            return;
        }

        const [token, combo] = params;
        if (!validateKeyCombo(combo)) {
            invocation.return_dbus_error(INVALID_ARGUMENT_ERROR, 'Invalid argument: key_combo');
            return;
        }

        // One wait at a time: a second call ends the first with "timeout" before anything is typed.
        this._finishPaste('timeout');

        const target = this._target;
        const resolved = Boolean(target) && token !== 0 && token === target.token;
        if (!resolved) {
            invocation.return_value(
                new GLib.Variant('(s)', [pasteResult({resolved: false, focused: false, combo})])
            );
            if (this._debugTiming) {
                const dt = GLib.get_monotonic_time() - t0;
                console.log(`coppy: timing ReturnFocusAndPaste result=no-target wait_us=${dt} send_us=0`);
            }
            return;
        }

        const state = {invocation, combo, window: target.window, t0, displayId: 0, timeoutId: 0};
        this._pasting = state;
        state.displayId = global.display.connect('notify::focus-window', () => {
            if (this._pasting === state && global.display.focus_window === state.window)
                this._sendComboAndFinish(state);
        });
        if (global.display.focus_window !== target.window)
            Main.activateWindow(target.window);
        if (global.display.focus_window === target.window)
            this._sendComboAndFinish(state);
        else
            this._armFocusTimeout(state);
    }

    /// Waits FOCUS_TIMEOUT_MS for the target's focus; focus arriving cancels it (_sendComboAndFinish).
    _armFocusTimeout(state) {
        state.timeoutId ||= GLib.timeout_add(GLib.PRIORITY_DEFAULT, FOCUS_TIMEOUT_MS, () => {
            state.timeoutId = 0;
            if (this._pasting === state)
                this._finishPasteState(state, 'timeout', 0, 0);
            return GLib.SOURCE_REMOVE;
        });
    }

    _sendComboAndFinish(state) {
        if (this._pasting !== state || state.settleId)
            return;
        // The focus timeout bounds the wait for focus only: the modifier wait has its own limit.
        if (state.timeoutId && global.display.focus_window === state.window) {
            GLib.source_remove(state.timeoutId);
            state.timeoutId = 0;
        }
        if (!state.settled) {
            state.settleId = GLib.timeout_add(GLib.PRIORITY_DEFAULT, PASTE_SETTLE_MS, () => {
                state.settleId = 0;
                state.settled = true;
                this._sendComboAndFinish(state);
                return GLib.SOURCE_REMOVE;
            });
            return;
        }
        const sendStart = this._debugTiming ? GLib.get_monotonic_time() : 0;
        // A shell modal (polkit, run dialog) can rise during the wait while focus_window stays
        // the target, and focus can move while a modifier is held: keys would land elsewhere.
        const gate = sendGate({
            focused: global.display.focus_window === state.window,
            normalMode: Main.actionMode === Shell.ActionMode.NORMAL,
        });
        if (gate === 'abort') {
            this._finishPasteState(state, 'timeout', 0, 0);
            return;
        }
        if (gate === 'refocus') {
            state.settled = false;
            this._armFocusTimeout(state);
            return;
        }
        if (state.combo !== 'none' && !this._modifiersLifted(state))
            return;
        const result = pasteResult({resolved: true, focused: true, combo: state.combo});
        if (this._debugTiming)
            console.log(`coppy: paste focus=${global.display.focus_window === state.window ? 'target' : 'other'}`);
        if (state.combo !== 'none') {
            // Keyvals, never keycodes: Insert is layout-independent (spike S3); release in
            // reverse order so a modifier is never lifted before the key it modifies.
            const keys = KEY_COMBOS[state.combo].map(name => Clutter[name]);
            const time = Clutter.get_current_event_time() ||
                Math.floor(GLib.get_monotonic_time() / 1000);
            const pressed = [];
            try {
                for (const keyval of keys) {
                    this._keyboard.notify_keyval(time, keyval, Clutter.KeyState.PRESSED);
                    pressed.push(keyval);
                }
            } finally {
                for (const keyval of pressed.reverse())
                    this._keyboard.notify_keyval(time, keyval, Clutter.KeyState.RELEASED);
            }
        }
        const sendUs = this._debugTiming ? GLib.get_monotonic_time() - sendStart : 0;
        this._finishPasteState(state, result, sendStart, sendUs);
    }

    /// False while the user's modifiers are held: polls again shortly, or answers "timeout".
    _modifiersLifted(state) {
        if (state.modifierPollId)
            return false;
        const [, , mods] = global.get_pointer();
        const held = (mods & HELD_MODIFIERS) !== 0;
        state.modifierSince ??= GLib.get_monotonic_time();
        const waitedMs = (GLib.get_monotonic_time() - state.modifierSince) / 1000;
        const decision = modifierWait(held, waitedMs);
        if (decision === 'timeout') {
            this._finishPasteState(state, 'timeout', 0, 0);
            return false;
        }
        if (decision === 'wait') {
            state.modifierPollId = GLib.timeout_add(GLib.PRIORITY_DEFAULT, 10, () => {
                state.modifierPollId = 0;
                this._sendComboAndFinish(state);
                return GLib.SOURCE_REMOVE;
            });
            return false;
        }
        return true;
    }

    /// Ends a waiting call (a superseding call or `disable()`), if any.
    _finishPaste(result) {
        if (this._pasting)
            this._finishPasteState(this._pasting, result, 0, 0);
    }

    _finishPasteState(state, result, sendStart, sendUs) {
        const waitUs = sendStart > 0
            ? sendStart - state.t0
            : GLib.get_monotonic_time() - state.t0;
        this._disarmPaste(state);
        if (this._debugTiming)
            console.log(`coppy: timing ReturnFocusAndPaste result=${result} wait_us=${waitUs} send_us=${sendUs}`);
        state.invocation.return_value(new GLib.Variant('(s)', [result]));
    }

    _disarmPaste(state) {
        if (state.displayId) {
            global.display.disconnect(state.displayId);
            state.displayId = 0;
        }
        if (state.timeoutId) {
            GLib.source_remove(state.timeoutId);
            state.timeoutId = 0;
        }
        if (state.modifierPollId) {
            GLib.source_remove(state.modifierPollId);
            state.modifierPollId = 0;
        }
        if (state.settleId) {
            GLib.source_remove(state.settleId);
            state.settleId = 0;
        }
        if (this._pasting === state)
            this._pasting = null;
    }

    /**
     * `true` only while the token's window is the focused one, `currentFocus` exists and
     * `_purpose` is the terminal purpose — which holds the IBus-mapped value the shell stores
     * (`C-019`; spike S3: the field stays stale at TERMINAL otherwise).
     */
    _handleTargetIsTerminalAsync(params, invocation) {
        const t0 = this._debugTiming ? GLib.get_monotonic_time() : 0;
        const sender = invocation.get_sender();
        if (!callerAllowed(sender, this._appOwner)) {
            console.log('coppy: TargetIsTerminal refused (not the app)');
            invocation.return_dbus_error(
                ACCESS_DENIED_ERROR,
                'Caller is not the unique owner of io.github.smlblr.Coppy'
            );
            return;
        }

        const [token] = params;
        const target = this._target;
        const terminal = isTerminal({
            tokenLive: Boolean(target) && token !== 0 && token === target.token,
            tokenWindowFocused: Boolean(target) && global.display.focus_window === target.window,
            currentFocusNonNull: Main.inputMethod.currentFocus != null,
            purpose: Main.inputMethod._purpose,
            terminalPurpose: IBus.InputPurpose.TERMINAL,
        });
        if (this._debugTiming) {
            const dt = GLib.get_monotonic_time() - t0;
            console.log(`coppy: timing TargetIsTerminal us=${dt}`);
        }
        invocation.return_value(new GLib.Variant('(b)', [terminal]));
    }

    _handleSlidePopupAsync(params, invocation) {
        const t0 = this._debugTiming ? GLib.get_monotonic_time() : 0;
        const sender = invocation.get_sender();
        if (!callerAllowed(sender, this._appOwner)) {
            console.log('coppy: SlidePopup refused (not the app)');
            invocation.return_dbus_error(
                ACCESS_DENIED_ERROR,
                'Caller is not the unique owner of io.github.smlblr.Coppy'
            );
            return;
        }

        const [extraWidth] = params;
        try {
            validateSlideExtraWidth(extraWidth);
        } catch (_) {
            invocation.return_dbus_error(INVALID_ARGUMENT_ERROR, 'Invalid argument: extra_width');
            return;
        }

        const popup = global.display.list_all_windows().find(win => this._isPopup(win));
        if (!popup) {
            invocation.return_value(new GLib.Variant('(s)', ['no-window']));
            return;
        }

        if (!this._preSlideX)
            this._preSlideX = new WeakMap();
        // The slide owns x from here; a pending re-clamp would undo it (TASK-2.2.1-R4).
        this._unwatchPlacementSize();

        const frame = popup.get_frame_rect();
        const workArea = Main.layoutManager.getWorkAreaForMonitor(popup.get_monitor());
        const pre = this._preSlideX.get(popup) ?? null;
        const {x, y, width, height, side} = computeSlide(
            frame, workArea, extraWidth, this._lastSlideSide, pre?.x ?? null, pre?.width ?? null);
        if (extraWidth > 0) {
            if (!this._preSlideX.has(popup))
                this._preSlideX.set(popup, {x: frame.x, width: frame.width});
        } else if (extraWidth < 0) {
            this._preSlideX.delete(popup);
        }
        this._lastSlideSide = extraWidth > 0 ? side : null;
        popup.move_resize_frame(true, x, y, width, height);
        if (this._debugTiming) {
            const dt = GLib.get_monotonic_time() - t0;
            console.log(`coppy: timing SlidePopup extra=${extraWidth} side=${side} us=${dt}`);
        }
        invocation.return_value(new GLib.Variant('(s)', [side]));
    }

    /**
     * Mint a focus token for the focused window *now* (TASK-3.1.1, ADR-015): openings without a
     * shortcut and `select --paste` need the window the user was in. `_setTarget` is what makes
     * "a newer token expires the older one" true — it clears the previous target first.
     */
    _handleFocusTargetAsync(params, invocation) {
        const sender = invocation.get_sender();
        if (!callerAllowed(sender, this._appOwner)) {
            console.log('coppy: FocusTarget refused (not the app)');
            invocation.return_dbus_error(
                ACCESS_DENIED_ERROR,
                'Caller is not the unique owner of io.github.smlblr.Coppy'
            );
            return;
        }

        const focus = global.display.focus_window;
        // The pid covers every window of the app, not only the popup (TASK-3.1.1); while the
        // async pid lookup is in flight, the popup's own identity is the fallback (see the task).
        const isAppWindow = focus != null && (this._appPid !== null
            ? focus.get_pid() === this._appPid
            : windowIdentity(focus).appId === APP_BUS_NAME && focus.get_title() === POPUP_TITLE);
        const {token, appId, wmClass} = focusTargetFor({
            focusWindow: focus,
            isAppWindow,
            tokens: this._tokens,
        });
        if (token !== 0)
            this._setTarget({token, window: focus, appId, wmClass});
        invocation.return_value(new GLib.Variant('(uss)', [token, appId, wmClass]));
    }

    /// Own the clipboard in the shell without focus (TASK-3.1.1, spike S2): one MIME type, ≤ 1 MiB.
    _handleWriteSelectionAsync(params, invocation) {
        const sender = invocation.get_sender();
        if (!callerAllowed(sender, this._appOwner)) {
            console.log('coppy: WriteSelection refused (not the app)');
            invocation.return_dbus_error(
                ACCESS_DENIED_ERROR,
                'Caller is not the unique owner of io.github.smlblr.Coppy'
            );
            return;
        }

        const [mimeType, payload] = params;
        const check = validateWriteSelection(mimeType, payload.length);
        if (!check.ok) {
            const tooLarge = check.error === TOO_LARGE_ERROR;
            console.log(`coppy: WriteSelection refused (${tooLarge ? 'too large' : 'invalid argument'})`);
            invocation.return_dbus_error(
                check.error,
                tooLarge ? 'Payload exceeds 1 MiB' : 'Invalid argument: mime_type'
            );
            return;
        }

        // One type only, so there is no marker and the echo merges by hash (TASK-3.1.1, §5.2).
        this._selectionSource = Meta.SelectionSourceMemory.new(mimeType, new GLib.Bytes(payload));
        this._selection.set_owner(Meta.SelectionType.SELECTION_CLIPBOARD, this._selectionSource);
        console.log('coppy: WriteSelection ok');
        invocation.return_value(null);
    }

    _handleReadSelectionAsync(params, invocation, fdList) {
        const t0 = this._debugTiming ? GLib.get_monotonic_time() : 0;
        const sender = invocation.get_sender();

        if (!callerAllowed(sender, this._appOwner)) {
            console.log('coppy: ReadSelection refused (not the app)');
            this._closeFdSilently(fdList, params?.[2]);
            invocation.return_dbus_error(
                ACCESS_DENIED_ERROR,
                'Caller is not the unique owner of io.github.smlblr.Coppy'
            );
            return;
        }

        const [serial, mimeType, fdIndex] = params;
        if (BigInt(serial) !== BigInt(this._serial.current)) {
            this._closeFdSilently(fdList, fdIndex);
            invocation.return_dbus_error(STALE_ERROR, 'Serial is no longer current');
            return;
        }

        let stolen = [];
        try {
            stolen = fdList ? fdList.steal_fds() : [];
        } catch (e) {
            invocation.return_gerror(e);
            return;
        }

        const rawFd = (typeof fdIndex === 'number' && fdIndex >= 0 && fdIndex < stolen.length)
            ? stolen[fdIndex]
            : -1;

        for (let i = 0; i < stolen.length; i++) {
            if (i !== fdIndex && stolen[i] >= 0) {
                try {
                    GLib.close(stolen[i]);
                } catch (_) {}
            }
        }

        if (rawFd < 0) {
            invocation.return_dbus_error(
                'org.gtk.GDBus.UnmappedGError.Quark._g_2dio_2derror_2dquark.Code0',
                'Invalid file descriptor'
            );
            return;
        }

        // One transfer in flight, each bounded in time: a source that never answers must not
        // pin fds and invocations in the shell (Phase-1.3 security review, finding 2).
        this._cancelTransfers();
        const stream = GioUnix.OutputStream.new(rawFd, true);
        const transfer = {cancellable: new Gio.Cancellable(), timeoutId: 0};
        transfer.timeoutId = GLib.timeout_add_seconds(
            GLib.PRIORITY_DEFAULT,
            TRANSFER_TIMEOUT_SECONDS,
            () => {
                transfer.timeoutId = 0;
                transfer.cancellable.cancel();
                return GLib.SOURCE_REMOVE;
            }
        );
        this._transfers.add(transfer);
        this._selection.transfer_async(
            Meta.SelectionType.SELECTION_CLIPBOARD,
            mimeType,
            -1,
            stream,
            transfer.cancellable,
            (sel, res) => {
                this._transfers?.delete(transfer);
                if (transfer.timeoutId) {
                    GLib.source_remove(transfer.timeoutId);
                    transfer.timeoutId = 0;
                }
                try {
                    sel.transfer_finish(res);
                    stream.close(null);
                    // C-013: transfer_finish returns boolean; return 0 written bytes.
                    invocation.return_value(new GLib.Variant('(t)', [0]));
                } catch (err) {
                    try {
                        stream.close(null);
                    } catch (_) {}
                    invocation.return_gerror(err);
                }
            }
        );

        if (this._debugTiming) {
            const dt = GLib.get_monotonic_time() - t0;
            console.log(`coppy: timing ReadSelection serial=${serial} us=${dt}`);
        }
    }

    _cancelTransfers() {
        for (const transfer of this._transfers ?? [])
            transfer.cancellable.cancel();
    }

    _closeFdSilently(fdList, _fdIndex) {
        try {
            if (fdList) {
                const stolen = fdList.steal_fds();
                for (const fd of stolen) {
                    if (fd >= 0)
                        GLib.close(fd);
                }
            }
        } catch (_) {}
    }
}
