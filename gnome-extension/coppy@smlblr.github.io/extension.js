import Clutter from 'gi://Clutter';
import Gio from 'gi://Gio';
import GioUnix from 'gi://GioUnix';
import GLib from 'gi://GLib';
import IBus from 'gi://IBus';
import Meta from 'gi://Meta';
import Shell from 'gi://Shell';
import St from 'gi://St';
import * as Config from 'resource:///org/gnome/shell/misc/config.js';
import * as Main from 'resource:///org/gnome/shell/ui/main.js';
import * as PanelMenu from 'resource:///org/gnome/shell/ui/panelMenu.js';
import * as PopupMenu from 'resource:///org/gnome/shell/ui/popupMenu.js';
import {Extension} from 'resource:///org/gnome/shell/extensions/extension.js';

import * as compat from './compat.js';
import {clampToWorkArea, computePopupPosition, computeSlide, listFrame, relativeAnchor} from './placement.js';
import {
    ACCESS_DENIED_ERROR,
    APP_BUS_NAME,
    APP_READY_BUS_NAME,
    BUS_NAME,
    FOCUS_TIMEOUT_MS,
    INTERFACE_XML,
    INVALID_ARGUMENT_ERROR,
    KEY_COMBOS,
    OBJECT_PATH,
    PANEL_MENU_ACTIONS,
    PASTE_SETTLE_MS,
    POPUP_TITLE,
    PRESENT_TIMEOUT_MS,
    PROTOCOL_VERSION,
    START_TIMEOUT_SECONDS,
    STALE_ERROR,
    TOO_LARGE_ERROR,
    TRANSFER_TIMEOUT_SECONDS,
    PendingPress,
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
    validatePanelIconState,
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

// How long after a panel menu row the shell waits for the app's window to focus (TASK-3.3.1-R8).
const FOCUS_NEXT_MS = 3000;

// The stock map effect grows a window up from its bottom edge; a popup opened from the panel
// button drops in from under the top bar instead, like the button's own menu (C-067b).
const PANEL_SLIDE_RISE = 16;
const PANEL_SLIDE_MS = 160;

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
        this._readyOwner = null;
        this._appSeenMs = 0;
        this._pending = new PendingPress();
        this._pendingTimer = 0;
        this._appAlive = false;
        this._transfers = new Set();
        this._tokens = TOKENS;
        this._appPid = null;
        this._shownWindows = new WeakSet();
        this._target = null;
        this._selectionSource = null;
        this._present = null;
        this._pasting = null;
        this._lastSlideSide = null;
        this._slidActor = null;
        // The panel button exists only while the app asks for it and is running (TASK-3.2.4-R3).
        this._panel = null;
        this._focusNext = null;
        this._panelState = {
            visible: false,
            icon: 'io.github.smlblr.Coppy-panel-symbolic',
            paused: false,
            ignoreNext: false,
            label: '',
            menu: ['Open Coppy', 'Pause capture', 'Ignore next copy', 'Preferences…', 'Quit'],
        };
        // One virtual keyboard for every paste, created once (§2.4; spike S3).
        this._keyboard = compat.defaultSeat()
            .create_virtual_device(Clutter.InputDeviceType.KEYBOARD_DEVICE);

        this._impl = {
            get ProtocolVersion() {
                return PROTOCOL_VERSION;
            },
            get ShellVersion() {
                return shellVersion(Config.PACKAGE_VERSION);
            },
            // The app predicts the preview's side from these before it asks for the slide (TASK-5.1.1).
            get WorkAreas() {
                return Main.layoutManager.monitors.map((_monitor, index) => {
                    const work = Main.layoutManager.getWorkAreaForMonitor(index);
                    return [work.x, work.y, work.width, work.height];
                });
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
            SetPanelIconAsync: (params, invocation) => {
                this._handleSetPanelIconAsync(params, invocation);
            },
        };

        this._dbus = Gio.DBusExportedObject.wrapJSObject(INTERFACE_XML, this._impl);
        this._dbus.export(Gio.DBus.session, OBJECT_PATH);

        this._nameId = Gio.bus_own_name_on_connection(
            Gio.DBus.session,
            BUS_NAME,
            Gio.BusNameOwnerFlags.NONE,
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
                this._appSeenMs = GLib.get_monotonic_time() / 1000;
                this._appPid = null;
                this._learnAppPid(nameOwner);
                this._setAppAlive(true);
                this._replayPending();
            },
            () => {
                this._appOwner = null;
                this._appPid = null;
                this._setAppAlive(false);
            }
        );

        // The app owns this name once it listens for ShortcutActivated (C-061).
        this._readyWatchId = Gio.bus_watch_name_on_connection(
            Gio.DBus.session,
            APP_READY_BUS_NAME,
            Gio.BusNameWatcherFlags.NONE,
            (_conn, _name, nameOwner) => {
                this._readyOwner = nameOwner;
                this._replayPending();
            },
            () => {
                this._readyOwner = null;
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
        this._windowCreatedId = global.display.connect(
            'window-created',
            (_display, window) => this._hideAppWindowUntilShown(window)
        );
        // Connected after the shell's own handler, so the stock close effect has already started.
        this._windowDestroyId = global.window_manager.connect(
            'destroy',
            (_wm, actor) => this._slideOut(actor)
        );
    }

    /// The window tracker lists a window at creation, so the dash draws an entry for every popup
    /// that is hidden only once it maps. The popup's identity is empty until `shown`: every window
    /// of the app is hidden from the lists at creation and the ones that are not the popup come
    /// back there (TASK-2.2.1-R6).
    _hideAppWindowUntilShown(window) {
        if (this._appPid === null || window.is_override_redirect() || window.get_pid() !== this._appPid)
            return;
        compat.hideFromWindowList(window);
        const id = window.connect('shown', () => {
            window.disconnect(id);
            this._shownWindows.add(window);
            if (this._isPopup(window))
                return;
            compat.showInWindowList(window);
            // The tracker picks the focused app among listed windows only, so one focused while still
            // hidden left its dock entry unhighlighted until the next focus change (C-078).
            if (window.has_focus())
                global.display.notify('focus-window');
        });
    }

    disable() {
        Main.wm.removeKeybinding('popup-shortcut');
        if (this._grabOpEndId) {
            global.display.disconnect(this._grabOpEndId);
            this._grabOpEndId = null;
        }
        if (this._windowDestroyId) {
            global.window_manager.disconnect(this._windowDestroyId);
            this._windowDestroyId = null;
        }
        this._slidActor = null;
        if (this._windowCreatedId) {
            global.display.disconnect(this._windowCreatedId);
            this._windowCreatedId = null;
        }
        this._destroyPanel();
        this._disarmFocusNext();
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
        // A kept press must not fire after the unlock that follows this disable() (screen lock).
        this._stopPendingTimer();
        this._pending.clear();
        this._pending = null;
        if (this._readyWatchId) {
            Gio.bus_unwatch_name(this._readyWatchId);
            this._readyWatchId = null;
        }
        this._readyOwner = null;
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
        this._syncPanel();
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
        // Opening and then toggling would close the popup the first press opened (ADR-023).
        if (this._pending.pending)
            return;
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
        const press = {token, x, y, appId, wmClass};
        if (this._appIsStarting()) {
            this._startApp(press);
            return;
        }
        this._emitShortcut(press);
        if (this._debugTiming) {
            const dt = GLib.get_monotonic_time() - t0;
            console.log(`coppy: timing ShortcutActivated token=${token} us=${dt}`);
        }
    }

    /// No owner, or an owner that appeared less than the start limit ago and has not said it listens
    /// (an autostart or a CLI start in progress). An app that never owns the Ready name, one from
    /// before this was added, is waited for once, for that limit, and then gets presses as before.
    _appIsStarting() {
        if (this._appOwner === null)
            return true;
        return this._readyOwner === null &&
            GLib.get_monotonic_time() / 1000 - this._appSeenMs < START_TIMEOUT_SECONDS * 1000;
    }

    _emitShortcut({token, x, y, appId, wmClass}) {
        this._dbus.emit_signal(
            'ShortcutActivated',
            new GLib.Variant('(uiiss)', [token, x, y, appId, wmClass])
        );
    }

    /// Nobody owns the app's name: ask the bus to start it (ADR-023) and keep the press until the
    /// app says it is ready. The call goes to the bus daemon, not the app, so no caller check
    /// applies (ADR-005). Async only: the shell's main loop must not wait on a start.
    _startApp(press) {
        const pending = this._pending;
        if (!pending.start(press, GLib.get_monotonic_time() / 1000))
            return;
        this._pendingTimer = GLib.timeout_add_seconds(GLib.PRIORITY_DEFAULT, START_TIMEOUT_SECONDS, () => {
            this._pendingTimer = 0;
            if (this._pending === pending && pending.timedOut())
                console.log('coppy: start timed out');
            return GLib.SOURCE_REMOVE;
        });
        console.log('coppy: starting the app for a shortcut press');
        Gio.DBus.session.call(
            'org.freedesktop.DBus', '/org/freedesktop/DBus', 'org.freedesktop.DBus',
            'StartServiceByName', new GLib.Variant('(su)', [APP_BUS_NAME, 0]),
            new GLib.VariantType('(u)'), Gio.DBusCallFlags.NONE, START_TIMEOUT_SECONDS * 1000 + 1000, null,
            (conn, res) => {
                try {
                    conn.call_finish(res);
                } catch (e) {
                    if (this._pending === pending && pending.timedOut()) {
                        this._stopPendingTimer();
                        console.log(`coppy: start failed ${Gio.DBusError.get_remote_error(e) ?? 'unknown'}`);
                    }
                    return;
                }
                // Already running and ready (the name watch had not fired yet at the press).
                this._replayPending();
            }
        );
    }

    /// Emits the kept press once the app owns its name and has said it listens. A token whose window
    /// went away meanwhile goes out as 0 (PendingPress).
    _replayPending() {
        if (!this._pending?.pending || this._appOwner === null || this._readyOwner !== this._appOwner)
            return;
        this._stopPendingTimer();
        const press = this._pending.nameAppeared(GLib.get_monotonic_time() / 1000, this._target?.token ?? 0);
        if (press)
            this._emitShortcut(press);
    }

    _stopPendingTimer() {
        if (this._pendingTimer) {
            GLib.source_remove(this._pendingTimer);
            this._pendingTimer = 0;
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
        // A hidden popup is the previous opening's: GTK 4.18 keeps its surface across a hide, so it is the
        // window that `shown` is still to come for, not one to place now (TASK-4.3.3).
        const existing = global.display.list_all_windows().find(win => this._isPopup(win) && !win.is_hidden());
        const frame = existing?.get_frame_rect();
        if (existing && frame.width > 0 && frame.height > 0) {
            invocation.return_value(new GLib.Variant('(s)', [this._place(existing, validation.request)]));
            return;
        }

        // The identity of a window that is created but not yet shown is empty, so `existing` misses it, and
        // a window created before this call has no `window-created` left to come: watch the app's own
        // windows for their `shown` (46 in an activation: the window was already there, TASK-4.3.3).
        const pending = existing
            ? [existing]
            : global.display.list_all_windows().filter(win =>
                this._appPid !== null && !win.is_override_redirect() && win.get_pid() === this._appPid &&
                // Preferences or Welcome, already shown, must not take the popup's stock-effect skip (M4 review).
                !(this._shownWindows.has(win) && !this._isPopup(win)));
        this._armPresent(
            invocation, validation.request, pending,
            existing && this._shownWindows.has(existing) ? existing : null
        );
    }

    /// `shownEarly` is the popup when its `shown` went by before the request and it is not yet sized:
    /// its first real size is the moment (46 in an activation, C-069).
    _armPresent(invocation, request, pendingWindows = [], shownEarly = null) {
        const state = {
            invocation,
            request,
            windowCreatedId: 0,
            shownHandlers: [],
            timeoutId: 0,
            skippedActor: null,
            painted: false,
        };
        // The stock map effect starts before `shown` and its identity is empty until then, so
        // the first window the app creates is the one whose effect a panel opening replaces.
        const skipStockEffect = window => {
            if (state.request.mode !== 'panel-icon' || state.skippedActor ||
                !St.Settings.get().enable_animations)
                return;
            const actor = window.get_compositor_private();
            if (!actor)
                return;
            Main.wm.skipNextEffect(actor);
            state.skippedActor = actor;
            // 46 and 48 map the window before this request is handled; a slide begun after that first frame
            // would flash the popup at rest first, so only the stock effect runs there (C-080).
            const frameId = actor.connect('first-frame', () => {
                actor.disconnect(frameId);
                state.painted = true;
            });
        };
        const watch = window => {
            const place = () => {
                // A transient surface like a menu: no dock entry, no Alt+Tab (TASK-2.2.1-R5).
                compat.hideFromWindowList(window);
                if (state.skippedActor && !state.painted && state.skippedActor === window.get_compositor_private())
                    this._slideIn(state.skippedActor);
                const t0 = this._debugTiming ? GLib.get_monotonic_time() : 0;
                const result = this._place(window, state.request);
                if (this._debugTiming) {
                    const dt = GLib.get_monotonic_time() - t0;
                    console.log(`coppy: timing PresentPopup result=${result} us=${dt}`);
                }
                this._finishPresentState(state, result);
            };
            const drop = ids => {
                state.shownHandlers = state.shownHandlers.filter(([, id]) => !ids.includes(id));
                ids.forEach(id => window.disconnect(id));
            };
            const ids = [];
            ids.push(window.connect('shown', () => {
                drop(ids);
                if (this._present !== state || !this._isPopup(window))
                    return; // identity is empty before `shown` (S1, MEMORY trap) — decide here.
                place();
            }));
            if (window === shownEarly) {
                ids.push(window.connect('size-changed', () => {
                    if (this._present !== state || window.get_frame_rect().width <= 0)
                        return;
                    drop(ids);
                    place();
                }));
            }
            ids.forEach(id => state.shownHandlers.push([window, id]));
        };
        state.windowCreatedId = global.display.connect('window-created', (_display, window) => {
            if (this._present !== state || window.is_override_redirect())
                return;
            skipStockEffect(window);
            watch(window);
        });
        pendingWindows.forEach(window => {
            skipStockEffect(window);
            watch(window);
        });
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

    /// Stands in for the stock map effect `_armPresent` skipped: fade in while dropping
    /// `PANEL_SLIDE_RISE` px. Runs on `shown`, before the first painted frame, so the window
    /// never flashes at rest first.
    _slideIn(actor) {
        this._slidActor = actor;
        actor.remove_all_transitions();
        actor.opacity = 0;
        actor.translation_y = -PANEL_SLIDE_RISE;
        actor.ease({
            opacity: 255,
            translation_y: 0,
            duration: PANEL_SLIDE_MS,
            mode: Clutter.AnimationMode.EASE_OUT_QUAD,
        });
    }

    /// A popup that dropped in from the panel rises back under it on close instead of the stock
    /// shrink about its centre (C-075). The stock opacity fade is kept: its end finishes the destroy.
    _slideOut(actor) {
        if (actor !== this._slidActor)
            return;
        this._slidActor = null;
        if (!actor.get_transition('opacity'))
            return;
        actor.remove_transition('scale-x');
        actor.remove_transition('scale-y');
        actor.set_scale(1, 1);
        actor.ease({
            translation_y: -PANEL_SLIDE_RISE,
            duration: PANEL_SLIDE_MS,
            mode: Clutter.AnimationMode.EASE_OUT_QUAD,
        });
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
        const state = {window, sizeId: 0, unmanagedId: 0, timeoutId: 0, boundId: 0};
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
        // A popup closed before its size settled: Mutter crashes on moving an unmanaged window (C-092).
        state.unmanagedId = window.connect('unmanaged', () => {
            if (this._placedWatch === state)
                this._unwatchPlacementSize();
        });
        this._placedWatch = state;
    }

    _unwatchPlacementSize() {
        const state = this._placedWatch;
        if (!state)
            return;
        this._placedWatch = null;
        if (state.boundId) {
            GLib.source_remove(state.boundId);
            state.boundId = 0;
        }
        if (state.timeoutId) {
            GLib.source_remove(state.timeoutId);
            state.timeoutId = 0;
        }
        if (state.sizeId) {
            state.window.disconnect(state.sizeId);
            state.sizeId = 0;
        }
        if (state.unmanagedId) {
            state.window.disconnect(state.unmanagedId);
            state.unmanagedId = 0;
        }
    }

    _onGrabOpEnd(window, op) {
        if (!window || !this._isPopup(window))
            return;
        if (op !== Meta.GrabOp.MOVING && op !== Meta.GrabOp.KEYBOARD_MOVING)
            return;
        const frame = window.get_frame_rect();
        const workArea = Main.layoutManager.getWorkAreaForMonitor(window.get_monitor());
        // The popup reopens without its preview: store the list's top-middle, and move the
        // pre-slide x with it so closing the pane does not jump back to where the drag began.
        const pre = this._preSlideX?.get(window) ?? null;
        const list = listFrame(
            {x: frame.x, y: frame.y, width: frame.width, height: frame.height},
            pre?.width ?? null,
            this._lastSlideSide
        );
        if (pre)
            this._preSlideX.set(window, {x: list.x, width: pre.width});
        const {relX, relY} = relativeAnchor(list, workArea);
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
        const {token, appId, wmClass} = focusTargetFor({
            focusWindow: focus,
            isAppWindow: this._isAppWindow(focus),
            tokens: this._tokens,
        });
        if (token !== 0)
            this._setTarget({token, window: focus, appId, wmClass});
        invocation.return_value(new GLib.Variant('(uss)', [token, appId, wmClass]));
    }

    /// The pid covers every window of the app, not only the popup (TASK-3.1.1); while the async
    /// pid lookup is in flight, the popup's own identity is the fallback.
    _isAppWindow(focus) {
        return focus != null && (this._appPid !== null
            ? focus.get_pid() === this._appPid
            : windowIdentity(focus).appId === APP_BUS_NAME && focus.get_title() === POPUP_TITLE);
    }

    /// The app's request for its panel button (TASK-3.2.4-R3): only the app may call it, and a bad
    /// value refuses the whole state.
    _handleSetPanelIconAsync(params, invocation) {
        const sender = invocation.get_sender();
        if (!callerAllowed(sender, this._appOwner)) {
            console.log('coppy: SetPanelIcon refused (not the app)');
            invocation.return_dbus_error(
                ACCESS_DENIED_ERROR,
                'Caller is not the unique owner of io.github.smlblr.Coppy'
            );
            return;
        }
        const check = validatePanelIconState(params[0]);
        if (!check.ok) {
            console.log(`coppy: SetPanelIcon refused (invalid ${check.key})`);
            invocation.return_dbus_error(INVALID_ARGUMENT_ERROR, `Invalid argument: ${check.key}`);
            return;
        }
        Object.assign(this._panelState, check.state);
        this._syncPanel();
        invocation.return_value(null);
    }

    _syncPanel() {
        const state = this._panelState;
        if (!state || !state.visible || !this._appAlive || !this._dbus) {
            this._destroyPanel();
            return;
        }
        if (!this._panel)
            this._createPanel();
        const panel = this._panel;
        panel.icon.icon_name = state.icon;
        panel.label.text = state.label;
        panel.label.visible = state.label !== '';
        panel.items.forEach((item, index) => item.label.text = state.menu[index]);
        panel.items[1].setOrnament(state.paused ? PopupMenu.Ornament.CHECK : PopupMenu.Ornament.NONE);
        panel.items[2].setOrnament(state.ignoreNext ? PopupMenu.Ornament.CHECK : PopupMenu.Ornament.NONE);
    }

    /// Left click opens the popup, right click the menu, middle click pauses (user decision
    /// 2026-10-29); how the stock button is made to leave the other two clicks alone is `compat.js`.
    _createPanel() {
        const button = new PanelMenu.Button(0.5, 'Coppy', false);
        button.style = '-natural-hpadding: 10px;';
        const box = new St.BoxLayout({style_class: 'panel-status-menu-box'});
        // The theme gives `system-status-icon` 6 px padding and 4 px margin a side; the tray icons
        // of AppIndicator skip it and sit 10 px from the button's edge, so Coppy's stays level
        // with them (user report 2026-10-31: 60 px against about 36).
        const icon = new St.Icon({style_class: 'system-status-icon', style: 'padding: 0; margin: 0;'});
        // The icon's zeroed padding left the label touching it; 6 px is the theme's own icon padding (C-075).
        const label = new St.Label({y_align: Clutter.ActorAlign.CENTER, visible: false, style: 'margin-left: 6px;'});
        box.add_child(icon);
        box.add_child(label);
        button.add_child(box);

        compat.connectPanelClicks(button, {
            primary: () => this._panelActivate(),
            middle: () => this._panelMenuAction('pause'),
        });

        const row = (action, onActivate) => {
            // NONE reserves the check mark's column on every row: only the checked row would
            // otherwise sit 16 px right of the others (TASK-3.2.4-R3, user report 2026-10-30).
            const item = new PopupMenu.PopupMenuItem('');
            item.setOrnament(PopupMenu.Ornament.NONE);
            item.connect('activate', onActivate);
            button.menu.addMenuItem(item);
            return item;
        };
        const open = row('open', () => this._panelActivate());
        button.menu.addMenuItem(new PopupMenu.PopupSeparatorMenuItem());
        const pause = row('pause', () => this._panelMenuAction('pause'));
        const ignoreNext = row('ignore-next', () => this._panelMenuAction('ignore-next'));
        button.menu.addMenuItem(new PopupMenu.PopupSeparatorMenuItem());
        const preferences = row('preferences', () => this._panelMenuAction('preferences'));
        const quit = row('quit', () => this._panelMenuAction('quit'));

        Main.panel.addToStatusArea('coppy', button);
        this._panel = {button, icon, label, items: [open, pause, ignoreNext, preferences, quit]};
    }

    _destroyPanel() {
        const panel = this._panel;
        this._panel = null;
        panel?.button.destroy();
    }

    /// A click on the icon: mint a token for the focused window now, as the shortcut does, and
    /// anchor the popup at the button's bottom-left (§5.9 `panel-icon`).
    _panelActivate() {
        if (!this._panel || !this._dbus)
            return;
        const focus = global.display.focus_window;
        const {token, appId, wmClass} = focusTargetFor({
            focusWindow: focus,
            isAppWindow: this._isAppWindow(focus),
            tokens: this._tokens,
        });
        if (token !== 0)
            this._setTarget({token, window: focus, appId, wmClass});
        const [x, y] = this._panel.button.get_transformed_position();
        this._dbus.emit_signal(
            'PanelIconActivated',
            new GLib.Variant('(uiiss)', [
                token,
                Math.round(x),
                Math.round(y + this._panel.button.get_height()),
                appId,
                wmClass,
            ])
        );
    }

    _panelMenuAction(action) {
        if (!PANEL_MENU_ACTIONS.includes(action) || !this._dbus)
            return;
        if (action === 'preferences')
            this._focusNextAppWindow();
        this._dbus.emit_signal('PanelMenuActivated', new GLib.Variant('(s)', [action]));
    }

    /// The app holds no activation token for a click that happened in the shell, so Mutter maps its Preferences
    /// window unfocused; the shell, which got the click, activates it (TASK-3.3.1-R8). A window the app already
    /// has open is raised from here too: its own `present()` carries no activation, and 46 ignores it where 48
    /// only marks the window for attention (C-080, found on the 46 container).
    _focusNextAppWindow() {
        this._disarmFocusNext();
        const open = global.display.list_all_windows()
            .filter(win => this._appPid !== null && !win.is_override_redirect() &&
                win.get_pid() === this._appPid && !this._isPopup(win))
            .sort((a, b) => b.get_stable_sequence() - a.get_stable_sequence());
        // Preferences may be the window that does not exist yet (Welcome is open): the armed path below raises it.
        if (open.length > 0)
            Main.activateWindow(open[0]);
        const createdId = global.display.connect('window-created', (_display, window) => {
            if (window.is_override_redirect() || this._appPid === null || window.get_pid() !== this._appPid)
                return;
            this._disarmFocusNext();
            const shownId = window.connect('shown', () => {
                window.disconnect(shownId);
                if (!this._isPopup(window))
                    Main.activateWindow(window);
            });
        });
        const timeoutId = GLib.timeout_add(GLib.PRIORITY_DEFAULT, FOCUS_NEXT_MS, () => {
            this._focusNext = null;
            global.display.disconnect(createdId);
            return GLib.SOURCE_REMOVE;
        });
        this._focusNext = {createdId, timeoutId};
    }

    _disarmFocusNext() {
        const armed = this._focusNext;
        if (!armed)
            return;
        this._focusNext = null;
        global.display.disconnect(armed.createdId);
        GLib.source_remove(armed.timeoutId);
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
