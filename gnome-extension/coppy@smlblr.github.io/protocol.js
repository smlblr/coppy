export const PROTOCOL_VERSION = 1;
export const APP_BUS_NAME = 'io.github.smlblr.Coppy';
/// Owned by the app once it listens for `ShortcutActivated` (C-061).
export const APP_READY_BUS_NAME = 'io.github.smlblr.Coppy.Ready';
/// How long a press waits for the app it started to become ready (ADR-023).
export const START_TIMEOUT_SECONDS = 5;
export const BUS_NAME = 'io.github.smlblr.Coppy.GnomeBridge';
export const OBJECT_PATH = '/io/github/smlblr/Coppy/GnomeBridge';
// Matches the app's READ_DEADLINE: past it the app has given up on the read anyway.
export const TRANSFER_TIMEOUT_SECONDS = 30;
export const INTERFACE_NAME = 'io.github.smlblr.Coppy.GnomeBridge1';

export const STALE_ERROR = 'io.github.smlblr.Coppy.Error.Stale';
export const ACCESS_DENIED_ERROR = 'io.github.smlblr.Coppy.Error.AccessDenied';
export const INVALID_ARGUMENT_ERROR = 'io.github.smlblr.Coppy.Error.InvalidArgument';
export const TOO_LARGE_ERROR = 'io.github.smlblr.Coppy.Error.TooLarge';

// The three exact wire names WriteSelection accepts, at most 1 MiB (API-CONTRACT, spike S2).
export const WRITE_SELECTION_TYPES = Object.freeze([
    'text/plain;charset=utf-8',
    'image/png',
    'text/uri-list',
]);
export const WRITE_SELECTION_MAX_BYTES = 1048576;
export const COPPY_MARKER = 'application/x-coppy';

// The popup window's identity, matched at `shown` (§5.9; at window-created both fields are empty).
export const POPUP_TITLE = 'coppy-popup';
// PresentPopup gives up waiting for the window after this (API-CONTRACT).
export const PRESENT_TIMEOUT_MS = 1000;

export const PRESENT_MODES = ['cursor', 'panel-icon', 'window', 'center', 'last-position'];
// §4.4 defaults for an absent request key (API-CONTRACT).
export const PRESENT_DEFAULTS = Object.freeze({
    mode: 'cursor',
    anchorX: 0,
    anchorY: 0,
    screen: 0,
    relX: 0.5,
    relY: 0.8,
});

// Wire name → keyval *names*: the extension resolves them via `Clutter[name]`, so this table
// stays free of `gi://` imports and every combo is unit-testable (TASK-2.2.2).
export const KEY_COMBOS = Object.freeze({
    'shift-insert': ['KEY_Shift_L', 'KEY_Insert'],
    'ctrl-shift-insert': ['KEY_Control_L', 'KEY_Shift_L', 'KEY_Insert'],
    'ctrl-v': ['KEY_Control_L', 'KEY_v'],
    'ctrl-shift-v': ['KEY_Control_L', 'KEY_Shift_L', 'KEY_v'],
    'none': [],
});

// The paste waits this long for the target's focus-in before answering "timeout" (PROJECT-PLAN §11.3).
export const FOCUS_TIMEOUT_MS = 500;

// Keys sent in the same turn as the focus change can reach the closing popup instead of the
// target: 20 of 100 live pastes into gedit were lost that way (TASK-2.4.2, popup-performance.md).
export const PASTE_SETTLE_MS = 40;

// Keys sent while the user still holds the selecting chord's Ctrl or Alt become another shortcut
// (Ctrl+Shift+Insert copies), so the paste waits for them to lift (C-029).
export const MODIFIER_WAIT_MS = 1000;

/// 'send' once no modifier is held, 'wait' while one is, 'timeout' after MODIFIER_WAIT_MS.
export function modifierWait(held, waitedMs) {
    if (!held)
        return 'send';
    return waitedMs >= MODIFIER_WAIT_MS ? 'timeout' : 'wait';
}

/// Checked right before the keys go out, after every wait: 'abort' under a shell modal, 'refocus'
/// when focus left the target meanwhile (wait for it again), 'send' otherwise (Phase-2.4 review).
export function sendGate({focused, normalMode}) {
    if (!normalMode)
        return 'abort';
    return focused ? 'send' : 'refocus';
}

// Export only implemented members (TASK-0.2.3, TASK-1.3.1).
export const INTERFACE_XML = `<node>
  <interface name="io.github.smlblr.Coppy.GnomeBridge1">
    <property name="ProtocolVersion" type="u" access="read"/>
    <property name="ShellVersion" type="s" access="read"/>
    <property name="WorkAreas" type="a(iiii)" access="read"/>
    <signal name="SelectionChanged">
      <arg name="serial" type="t"/>
      <arg name="selection" type="s"/>
      <arg name="mime_types" type="as"/>
      <arg name="app_id" type="s"/>
      <arg name="wm_class" type="s"/>
      <arg name="from_coppy" type="b"/>
    </signal>
    <method name="ReadSelection">
      <arg name="serial" type="t" direction="in"/>
      <arg name="mime_type" type="s" direction="in"/>
      <arg name="fd" type="h" direction="in"/>
      <arg name="written" type="t" direction="out"/>
    </method>
    <signal name="ShortcutActivated">
      <arg name="focus_token" type="u"/>
      <arg name="pointer_x" type="i"/>
      <arg name="pointer_y" type="i"/>
      <arg name="app_id" type="s"/>
      <arg name="wm_class" type="s"/>
    </signal>
    <method name="PresentPopup">
      <arg name="request" type="a{sv}" direction="in"/>
      <arg name="result" type="s" direction="out"/>
    </method>
    <signal name="PopupMoved">
      <arg name="rel_x" type="d"/>
      <arg name="rel_y" type="d"/>
    </signal>
    <method name="ReturnFocusAndPaste">
      <arg name="focus_token" type="u" direction="in"/>
      <arg name="key_combo" type="s" direction="in"/>
      <arg name="result" type="s" direction="out"/>
    </method>
    <method name="TargetIsTerminal">
      <arg name="focus_token" type="u" direction="in"/>
      <arg name="terminal" type="b" direction="out"/>
    </method>
    <method name="SlidePopup">
      <arg name="extra_width" type="i" direction="in"/>
      <arg name="result" type="s" direction="out"/>
    </method>
    <method name="FocusTarget">
      <arg name="focus_token" type="u" direction="out"/>
      <arg name="app_id" type="s" direction="out"/>
      <arg name="wm_class" type="s" direction="out"/>
    </method>
    <method name="WriteSelection">
      <arg name="mime_type" type="s" direction="in"/>
      <arg name="bytes" type="ay" direction="in"/>
    </method>
    <signal name="PanelIconActivated">
      <arg name="focus_token" type="u"/>
      <arg name="anchor_x" type="i"/>
      <arg name="anchor_y" type="i"/>
      <arg name="app_id" type="s"/>
      <arg name="wm_class" type="s"/>
    </signal>
    <signal name="PanelMenuActivated">
      <arg name="action" type="s"/>
    </signal>
    <method name="SetPanelIcon">
      <arg name="state" type="a{sv}" direction="in"/>
    </method>
  </interface>
</node>`;

// The panel menu's rows in order; *Open Coppy* is `PanelIconActivated` again, the other four are
// `PanelMenuActivated` actions (TASK-3.2.4-R3).
export const PANEL_MENU_LABEL_COUNT = 5;
export const PANEL_MENU_ACTIONS = Object.freeze(['pause', 'ignore-next', 'preferences', 'quit']);
const PANEL_TEXT_MAX = 200;

/// Validate a SetPanelIcon `a{sv}` whose values are still GLib.Variants. Unknown keys are
/// ignored; a known key of the wrong type or shape fails the whole call, so a half-applied state
/// never reaches the panel. `icon` is a theme icon *name* (never a path); `menu` is the five row
/// labels, translated by the app. Returns `{ok: true, state}` or `{ok: false, key}`.
export function validatePanelIconState(dict) {
    const state = {};
    const text = value => typeof value === 'string' && value.length <= PANEL_TEXT_MAX &&
        !/[\u0000-\u001f\u007f]/.test(value);
    for (const [key, value] of Object.entries(dict ?? {})) {
        const type = value?.get_type_string?.();
        switch (key) {
        case 'visible':
        case 'paused':
            if (type !== 'b')
                return {ok: false, key};
            state[key] = value.deepUnpack();
            break;
        case 'ignore-next':
            if (type !== 'b')
                return {ok: false, key};
            state.ignoreNext = value.deepUnpack();
            break;
        case 'icon':
            if (type !== 's')
                return {ok: false, key};
            state.icon = value.deepUnpack();
            if (!/^[A-Za-z0-9._-]{1,96}$/.test(state.icon))
                return {ok: false, key};
            break;
        case 'label':
            if (type !== 's')
                return {ok: false, key};
            state.label = value.deepUnpack();
            if (!text(state.label))
                return {ok: false, key};
            break;
        case 'menu':
            if (type !== 'as')
                return {ok: false, key};
            state.menu = value.deepUnpack();
            if (state.menu.length !== PANEL_MENU_LABEL_COUNT || !state.menu.every(label => text(label) && label !== ''))
                return {ok: false, key};
            break;
        default:
            break;
        }
    }
    return {ok: true, state};
}

export function shellVersion(packageVersion) {
    if (typeof packageVersion !== 'string' || !/^\d+\.[A-Za-z0-9._-]+$/.test(packageVersion))
        throw new Error(`Invalid GNOME Shell version: ${String(packageVersion)}`);
    return packageVersion;
}

export function fromCoppy(mimeTypes) {
    return Array.isArray(mimeTypes) && mimeTypes.includes(COPPY_MARKER);
}

export function callerAllowed(sender, appOwner) {
    return typeof sender === 'string' &&
        typeof appOwner === 'string' &&
        sender.length > 0 &&
        sender === appOwner;
}

/// A window's identity as SelectionChanged derives it: GTK app id, then sandboxed id, else `""`;
/// the wm_class fallback for non-GTK/XWayland apps stays the app's job (§5.8, spike S3).
export function windowIdentity(win) {
    return {
        appId: win.get_gtk_application_id?.() || win.get_sandboxed_app_id?.() || '',
        wmClass: win.get_wm_class?.() || '',
    };
}

/// FocusTarget's decision (TASK-3.1.1, ADR-015): nothing focused or a window of the app answers
/// 0; otherwise mint through the shared token table, so a newer token expires the older one
/// exactly as a shortcut's does. Minting stays with this one table — no remembered window.
export function focusTargetFor({focusWindow, isAppWindow, tokens}) {
    if (!focusWindow || isAppWindow)
        return {token: 0, appId: '', wmClass: ''};
    const {appId, wmClass} = windowIdentity(focusWindow);
    return {token: tokens.next(), appId, wmClass};
}

/// Focus tokens are increasing u32s that never take 0 — 0 means "no target" everywhere in the
/// contract, and only the latest token is ever kept (PHASE-2.2-PLAN §4).
export class TokenCounter {
    constructor() {
        this._current = 0;
    }

    next() {
        this._current = this._current === 0xFFFFFFFF ? 1 : this._current + 1;
        return this._current;
    }

    get current() {
        return this._current;
    }
}

/// The one press kept while the extension starts the app (ADR-023): pure, so the timer and the
/// bus stay in `extension.js`. A second press while one is kept is ignored: the user pressed
/// twice because nothing showed yet, and replaying both would close the popup the first opened.
export class PendingPress {
    constructor(timeoutMs = START_TIMEOUT_SECONDS * 1000) {
        this._timeoutMs = timeoutMs;
        this._press = null;
        this._since = 0;
    }

    get pending() {
        return this._press !== null;
    }

    /// `true` when the press is kept, `false` when one is already waiting.
    start(press, nowMs) {
        if (this._press)
            return false;
        this._press = press;
        this._since = nowMs;
        return true;
    }

    /// The press to emit, or `null` when none waits or it came too late. A token that is no longer
    /// the live one goes out as 0, like a press with no focused window.
    nameAppeared(nowMs, liveToken) {
        const press = this._press;
        this._press = null;
        if (!press || nowMs - this._since > this._timeoutMs)
            return null;
        return press.token === liveToken ? press : {...press, token: 0, appId: '', wmClass: ''};
    }

    /// `true` when a waiting press was dropped.
    timedOut() {
        const dropped = this._press !== null;
        this._press = null;
        return dropped;
    }

    clear() {
        this._press = null;
    }
}

/// Validate a PresentPopup `a{sv}` dict whose values are still GLib.Variants (validate before
/// unpacking further, so the type itself is checkable). Unknown keys are ignored; missing keys
/// take the §4.4 defaults. Returns `{ok: true, request}` or `{ok: false, key}`.
export function validatePresentRequest(dict) {
    const request = {...PRESENT_DEFAULTS};
    for (const [key, value] of Object.entries(dict ?? {})) {
        const type = value?.get_type_string?.();
        switch (key) {
        case 'mode':
            if (type !== 's')
                return {ok: false, key};
            request.mode = value.deepUnpack();
            if (!PRESENT_MODES.includes(request.mode))
                return {ok: false, key};
            break;
        case 'anchor_x':
            if (type !== 'i')
                return {ok: false, key};
            request.anchorX = value.deepUnpack();
            break;
        case 'anchor_y':
            if (type !== 'i')
                return {ok: false, key};
            request.anchorY = value.deepUnpack();
            break;
        case 'screen':
            if (type !== 'i')
                return {ok: false, key};
            request.screen = value.deepUnpack();
            if (request.screen < 0)
                return {ok: false, key};
            break;
        case 'rel_x':
            if (type !== 'd')
                return {ok: false, key};
            request.relX = value.deepUnpack();
            if (!Number.isFinite(request.relX) || request.relX < 0 || request.relX > 1)
                return {ok: false, key};
            break;
        case 'rel_y':
            if (type !== 'd')
                return {ok: false, key};
            request.relY = value.deepUnpack();
            if (!Number.isFinite(request.relY) || request.relY < 0 || request.relY > 1)
                return {ok: false, key};
            break;
        default:
            break;
        }
    }
    return {ok: true, request};
}

/// A key_combo is valid when it is one of the five wire names; anything else is InvalidArgument.
export function validateKeyCombo(combo) {
    return typeof combo === 'string' && Object.hasOwn(KEY_COMBOS, combo);
}

/// Map the three facts of a paste call to its result string (API-CONTRACT).
export function pasteResult({resolved, focused, combo}) {
    if (!resolved)
        return 'no-target';
    if (!focused)
        return 'timeout';
    if (combo === 'none')
        return 'focused';
    return 'pasted';
}

/// True only when the token is the stored live one, its window is the focused one, `currentFocus`
/// exists and `_purpose` equals the terminal purpose (the shell stores the IBus-mapped value —
/// `C-019`). The `currentFocusNonNull` guard is S3's stale-`_purpose` rule; every caller must pass
/// all four facts, so no branch can be skipped silently.
export function isTerminal({tokenLive, tokenWindowFocused, currentFocusNonNull, purpose, terminalPurpose}) {
    return tokenLive && tokenWindowFocused && currentFocusNonNull && purpose === terminalPurpose;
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

export function validateSlideExtraWidth(extraWidth) {
    if (typeof extraWidth !== 'number' || !Number.isInteger(extraWidth) || extraWidth === 0 || extraWidth < -32767 || extraWidth > 32767)
        throw new Error(`Invalid extra_width: ${String(extraWidth)}`);
    return extraWidth;
}

/// WriteSelection's gate, run before the selection is touched (TASK-3.1.1): exactly one of the
/// three wire names, at most 1 MiB. The answer carries the wire error name, so the refusal kind
/// is testable without a bus.
export function validateWriteSelection(mimeType, length) {
    if (typeof mimeType !== 'string' || !WRITE_SELECTION_TYPES.includes(mimeType))
        return {ok: false, error: INVALID_ARGUMENT_ERROR};
    if (!Number.isInteger(length) || length < 0)
        return {ok: false, error: INVALID_ARGUMENT_ERROR};
    if (length > WRITE_SELECTION_MAX_BYTES)
        return {ok: false, error: TOO_LARGE_ERROR};
    return {ok: true};
}

