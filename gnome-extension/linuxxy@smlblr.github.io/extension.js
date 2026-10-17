import Gio from 'gi://Gio';
import GioUnix from 'gi://GioUnix';
import GLib from 'gi://GLib';
import Meta from 'gi://Meta';
import Shell from 'gi://Shell';
import * as Config from 'resource:///org/gnome/shell/misc/config.js';
import * as Main from 'resource:///org/gnome/shell/ui/main.js';
import {Extension} from 'resource:///org/gnome/shell/extensions/extension.js';

import {computePopupPosition, relativeAnchor} from './placement.js';
import {
    ACCESS_DENIED_ERROR,
    APP_BUS_NAME,
    BUS_NAME,
    INTERFACE_XML,
    INVALID_ARGUMENT_ERROR,
    OBJECT_PATH,
    POPUP_TITLE,
    PRESENT_TIMEOUT_MS,
    PROTOCOL_VERSION,
    STALE_ERROR,
    TRANSFER_TIMEOUT_SECONDS,
    SerialCounter,
    TokenCounter,
    callerAllowed,
    fromLinuxxy,
    shellVersion,
    validatePresentRequest,
    windowIdentity,
} from './protocol.js';

export default class LinuxxyExtension extends Extension {
    enable() {
        this._serial = new SerialCounter();
        this._debugTiming = GLib.getenv('LINUXXY_DEBUG_TIMING') === '1';
        this._appOwner = null;
        this._appAlive = false;
        this._transfers = new Set();
        this._tokens = new TokenCounter();
        this._target = null;
        this._present = null;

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
        };

        this._dbus = Gio.DBusExportedObject.wrapJSObject(INTERFACE_XML, this._impl);
        this._dbus.export(Gio.DBus.session, OBJECT_PATH);

        this._nameId = Gio.bus_own_name_on_connection(
            Gio.DBus.session,
            BUS_NAME,
            Gio.BusNameOwnerFlags.NONE,
            null,
            null,
            () => console.log('linuxxy: bridge name lost')
        );

        // Track unique owner for caller checks (ADR-005, C-003).
        this._appWatchId = Gio.bus_watch_name_on_connection(
            Gio.DBus.session,
            APP_BUS_NAME,
            Gio.BusNameWatcherFlags.NONE,
            (_conn, _name, nameOwner) => {
                this._appOwner = nameOwner;
                this._setAppAlive(true);
            },
            () => {
                this._appOwner = null;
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
        this._clearTarget();
        this._tokens = null;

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
        console.log(`linuxxy: app ${alive ? 'present' : 'gone'}`);
    }

    _onOwnerChanged(type, source) {
        if (type !== Meta.SelectionType.SELECTION_CLIPBOARD)
            return;

        const t0 = this._debugTiming ? GLib.get_monotonic_time() : 0;
        // A read of the previous owner can only answer stale bytes from now on.
        this._cancelTransfers();
        const serial = this._serial.next();
        const mimeTypes = source ? Array.from(this._selection.get_mimetypes(type) || []) : [];
        const isFromLinuxxy = fromLinuxxy(mimeTypes);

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
                isFromLinuxxy,
            ])
        );

        if (this._debugTiming) {
            const dt = GLib.get_monotonic_time() - t0;
            console.log(`linuxxy: timing owner-changed serial=${serial} us=${dt}`);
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
            console.log(`linuxxy: timing ShortcutActivated token=${token} us=${dt}`);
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
        if (this._target?.unmanagedId)
            this._target.window.disconnect(this._target.unmanagedId);
        this._target = null;
    }

    _isPopup(window) {
        const {appId} = windowIdentity(window);
        return appId === APP_BUS_NAME && window.get_title() === POPUP_TITLE;
    }

    _handlePresentPopupAsync(params, invocation) {
        const sender = invocation.get_sender();
        if (!callerAllowed(sender, this._appOwner)) {
            console.log('linuxxy: PresentPopup refused (not the app)');
            invocation.return_dbus_error(
                ACCESS_DENIED_ERROR,
                'Caller is not the unique owner of io.github.smlblr.Linuxxy'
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

        // A second present while the popup is open: place the mapped window now.
        const existing = global.display.list_all_windows().find(win => this._isPopup(win));
        if (existing) {
            invocation.return_value(new GLib.Variant('(s)', [this._place(existing, validation.request)]));
            return;
        }

        this._armPresent(invocation, validation.request);
    }

    _armPresent(invocation, request) {
        const state = {
            invocation,
            request,
            windowCreatedId: 0,
            shownHandlers: [],
            timeoutId: 0,
        };
        state.windowCreatedId = global.display.connect('window-created', (_display, window) => {
            if (this._present !== state || window.is_override_redirect())
                return;
            const shownId = window.connect('shown', () => {
                window.disconnect(shownId);
                state.shownHandlers = state.shownHandlers.filter(([, id]) => id !== shownId);
                if (this._present !== state || !this._isPopup(window))
                    return; // identity is empty before `shown` (S1, MEMORY trap) — decide here.
                const t0 = this._debugTiming ? GLib.get_monotonic_time() : 0;
                const result = this._place(window, state.request);
                if (this._debugTiming) {
                    const dt = GLib.get_monotonic_time() - t0;
                    console.log(`linuxxy: timing PresentPopup result=${result} us=${dt}`);
                }
                this._finishPresentState(state, result);
            });
            state.shownHandlers.push([window, shownId]);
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
        const {x, y} = computePopupPosition({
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

        window.move_frame(true, x, y);
        Main.activateWindow(window);

        const landed = window.get_frame_rect();
        // ±1 absorbs fractional-scale rounding (§15 item 21: "degraded" means Mutter places it).
        return Math.abs(landed.x - x) <= 1 && Math.abs(landed.y - y) <= 1 ? 'ok' : 'degraded';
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

    _handleReadSelectionAsync(params, invocation, fdList) {
        const t0 = this._debugTiming ? GLib.get_monotonic_time() : 0;
        const sender = invocation.get_sender();

        if (!callerAllowed(sender, this._appOwner)) {
            console.log('linuxxy: ReadSelection refused (not the app)');
            this._closeFdSilently(fdList, params?.[2]);
            invocation.return_dbus_error(
                ACCESS_DENIED_ERROR,
                'Caller is not the unique owner of io.github.smlblr.Linuxxy'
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
            console.log(`linuxxy: timing ReadSelection serial=${serial} us=${dt}`);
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
