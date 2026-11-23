import Gio from 'gi://Gio';
import GLib from 'gi://GLib';

import {
    ACCESS_DENIED_ERROR,
    APP_BUS_NAME,
    BUS_NAME,
    FOCUS_TIMEOUT_MS,
    INTERFACE_NAME,
    INTERFACE_XML,
    INVALID_ARGUMENT_ERROR,
    KEY_COMBOS,
    COPPY_MARKER,
    OBJECT_PATH,
    PRESENT_DEFAULTS,
    PROTOCOL_VERSION,
    STALE_ERROR,
    TOO_LARGE_ERROR,
    WRITE_SELECTION_MAX_BYTES,
    WRITE_SELECTION_TYPES,
    PendingPress,
    SerialCounter,
    TokenCounter,
    callerAllowed,
    focusTargetFor,
    fromCoppy,
    isTerminal,
    MODIFIER_WAIT_MS,
    modifierWait,
    pasteResult,
    sendGate,
    shellVersion,
    validateKeyCombo,
    validatePresentRequest,
    validatePanelIconState,
    validateSlideExtraWidth,
    validateWriteSelection,
    windowIdentity,
} from '../coppy@smlblr.github.io/protocol.js';

function assert(condition, message) {
    if (!condition)
        throw new Error(message);
}

function assertEq(actual, expected, label) {
    if (actual !== expected)
        throw new Error(`${label}: expected ${JSON.stringify(expected)}, got ${JSON.stringify(actual)}`);
}

function assertThrows(fn, label) {
    let threw = false;
    try {
        fn();
    } catch (_err) {
        threw = true;
    }
    if (!threw)
        throw new Error(`${label}: expected function to throw`);
}

export default [
    {
        name: 'protocol constants match PROJECT-PLAN §2.4 and TASK-1.3.1',
        fn() {
            assertEq(PROTOCOL_VERSION, 1, 'PROTOCOL_VERSION');
            assertEq(APP_BUS_NAME, 'io.github.smlblr.Coppy', 'APP_BUS_NAME');
            assertEq(BUS_NAME, 'io.github.smlblr.Coppy.GnomeBridge', 'BUS_NAME');
            assertEq(OBJECT_PATH, '/io/github/smlblr/Coppy/GnomeBridge', 'OBJECT_PATH');
            assertEq(INTERFACE_NAME, 'io.github.smlblr.Coppy.GnomeBridge1', 'INTERFACE_NAME');
            assertEq(STALE_ERROR, 'io.github.smlblr.Coppy.Error.Stale', 'STALE_ERROR');
            assertEq(ACCESS_DENIED_ERROR, 'io.github.smlblr.Coppy.Error.AccessDenied', 'ACCESS_DENIED_ERROR');
            assertEq(INVALID_ARGUMENT_ERROR, 'io.github.smlblr.Coppy.Error.InvalidArgument', 'INVALID_ARGUMENT_ERROR');
            assertEq(TOO_LARGE_ERROR, 'io.github.smlblr.Coppy.Error.TooLarge', 'TOO_LARGE_ERROR');
            assertEq(WRITE_SELECTION_MAX_BYTES, 1048576, 'WRITE_SELECTION_MAX_BYTES');
            assertEq(WRITE_SELECTION_TYPES.length, 3, 'WRITE_SELECTION_TYPES length');
            assertEq(WRITE_SELECTION_TYPES[0], 'text/plain;charset=utf-8', 'WRITE_SELECTION_TYPES[0]');
            assertEq(WRITE_SELECTION_TYPES[1], 'image/png', 'WRITE_SELECTION_TYPES[1]');
            assertEq(WRITE_SELECTION_TYPES[2], 'text/uri-list', 'WRITE_SELECTION_TYPES[2]');
            assertEq(COPPY_MARKER, 'application/x-coppy', 'COPPY_MARKER');
            assertEq(PRESENT_DEFAULTS.mode, 'cursor', 'PRESENT_DEFAULTS.mode');
            assertEq(PRESENT_DEFAULTS.screen, 0, 'PRESENT_DEFAULTS.screen');
            assertEq(PRESENT_DEFAULTS.relX, 0.5, 'PRESENT_DEFAULTS.relX');
            assertEq(PRESENT_DEFAULTS.relY, 0.8, 'PRESENT_DEFAULTS.relY');
        },
    },
    {
        name: 'INTERFACE_XML exports exactly two properties, five signals and eight methods',
        fn() {
            const node = Gio.DBusNodeInfo.new_for_xml(INTERFACE_XML);
            assertEq(node.interfaces.length, 1, 'interface count');
            const iface = node.lookup_interface(INTERFACE_NAME);
            assert(iface !== null, 'interface GnomeBridge1 not found');
            assertEq(iface.properties.length, 3, 'properties count');
            assertEq(iface.signals.length, 5, 'signals count');
            assertEq(iface.methods.length, 8, 'methods count');

            // TASK-3.2.4-R3: the panel button's members.
            const panelIcon = iface.lookup_signal('PanelIconActivated');
            assertEq(panelIcon.args.map(a => a.signature).join(''), 'uiiss', 'PanelIconActivated signature');
            const panelMenu = iface.lookup_signal('PanelMenuActivated');
            assertEq(panelMenu.args.map(a => a.signature).join(''), 's', 'PanelMenuActivated signature');
            const setPanel = iface.lookup_method('SetPanelIcon');
            assertEq(setPanel.in_args.map(a => a.signature).join(''), 'a{sv}', 'SetPanelIcon in-args');
            assertEq(setPanel.out_args.length, 0, 'SetPanelIcon answers nothing');

            const protoProp = iface.lookup_property('ProtocolVersion');
            assert(protoProp !== null, 'ProtocolVersion property missing');
            assertEq(protoProp.signature, 'u', 'ProtocolVersion signature');
            assertEq(protoProp.flags, Gio.DBusPropertyInfoFlags.READABLE, 'ProtocolVersion flags');

            const shellProp = iface.lookup_property('ShellVersion');
            assert(shellProp !== null, 'ShellVersion property missing');
            assertEq(shellProp.signature, 's', 'ShellVersion signature');
            assertEq(shellProp.flags, Gio.DBusPropertyInfoFlags.READABLE, 'ShellVersion flags');

            // TASK-5.1.1: the work areas the app predicts the preview's side from.
            const workProp = iface.lookup_property('WorkAreas');
            assert(workProp !== null, 'WorkAreas property missing');
            assertEq(workProp.signature, 'a(iiii)', 'WorkAreas signature');
            assertEq(workProp.flags, Gio.DBusPropertyInfoFlags.READABLE, 'WorkAreas flags');

            const sig = iface.lookup_signal('SelectionChanged');
            assert(sig !== null, 'SelectionChanged signal missing');
            assertEq(sig.args.length, 6, 'SelectionChanged args count');
            assertEq(sig.args.map(a => a.signature).join(''), 'tsasssb', 'SelectionChanged signature');

            const shortcut = iface.lookup_signal('ShortcutActivated');
            assert(shortcut !== null, 'ShortcutActivated signal missing');
            assertEq(shortcut.args.map(a => a.signature).join(''), 'uiiss', 'ShortcutActivated signature');

            const moved = iface.lookup_signal('PopupMoved');
            assert(moved !== null, 'PopupMoved signal missing');
            assertEq(moved.args.map(a => a.signature).join(''), 'dd', 'PopupMoved signature');

            const method = iface.lookup_method('ReadSelection');
            assert(method !== null, 'ReadSelection method missing');
            assertEq(method.in_args.length, 3, 'ReadSelection in_args count');
            assertEq(method.in_args.map(a => a.signature).join(''), 'tsh', 'ReadSelection in_args signature');
            assertEq(method.out_args.length, 1, 'ReadSelection out_args count');
            assertEq(method.out_args[0].signature, 't', 'ReadSelection out_args signature');

            const present = iface.lookup_method('PresentPopup');
            assert(present !== null, 'PresentPopup method missing');
            assertEq(present.in_args.map(a => a.signature).join(''), 'a{sv}', 'PresentPopup in_args signature');
            assertEq(present.out_args.map(a => a.signature).join(''), 's', 'PresentPopup out_args signature');

            const paste = iface.lookup_method('ReturnFocusAndPaste');
            assert(paste !== null, 'ReturnFocusAndPaste method missing');
            assertEq(paste.in_args.map(a => a.signature).join(''), 'us', 'ReturnFocusAndPaste in_args signature');
            assertEq(paste.out_args.map(a => a.signature).join(''), 's', 'ReturnFocusAndPaste out_args signature');

            const terminal = iface.lookup_method('TargetIsTerminal');
            assert(terminal !== null, 'TargetIsTerminal method missing');
            assertEq(terminal.in_args.map(a => a.signature).join(''), 'u', 'TargetIsTerminal in_args signature');
            assertEq(terminal.out_args.map(a => a.signature).join(''), 'b', 'TargetIsTerminal out_args signature');

            const slide = iface.lookup_method('SlidePopup');
            assert(slide !== null, 'SlidePopup method missing');
            assertEq(slide.in_args.map(a => a.signature).join(''), 'i', 'SlidePopup in_args signature');
            assertEq(slide.out_args.map(a => a.signature).join(''), 's', 'SlidePopup out_args signature');

            const focusTarget = iface.lookup_method('FocusTarget');
            assert(focusTarget !== null, 'FocusTarget method missing');
            assertEq(focusTarget.in_args.length, 0, 'FocusTarget in_args count');
            assertEq(focusTarget.out_args.map(a => a.signature).join(''), 'uss', 'FocusTarget out_args signature');
            assertEq(focusTarget.out_args.map(a => a.name).join(','), 'focus_token,app_id,wm_class',
                'FocusTarget out_args names');

            const writeSelection = iface.lookup_method('WriteSelection');
            assert(writeSelection !== null, 'WriteSelection method missing');
            assertEq(writeSelection.in_args.map(a => a.signature).join(''), 'say', 'WriteSelection in_args signature');
            assertEq(writeSelection.in_args.map(a => a.name).join(','), 'mime_type,bytes',
                'WriteSelection in_args names');
            assertEq(writeSelection.out_args.length, 0, 'WriteSelection out_args count');
        },
    },
    {
        name: 'fromCoppy detects application/x-coppy marker accurately',
        fn() {
            assertEq(fromCoppy(['text/plain']), false, 'plain text');
            assertEq(fromCoppy(['text/plain', 'application/x-coppy']), true, 'marker present');
            assertEq(fromCoppy(['application/x-coppy']), true, 'marker only');
            assertEq(fromCoppy([]), false, 'empty array');
            assertEq(fromCoppy(null), false, 'null input');
            assertEq(fromCoppy('application/x-coppy'), false, 'string instead of array');
        },
    },
    {
        name: 'callerAllowed enforces strict match with unique bus name owner',
        fn() {
            assertEq(callerAllowed(null, ':1.42'), false, 'null sender');
            assertEq(callerAllowed('', ':1.42'), false, 'empty sender');
            assertEq(callerAllowed(':1.43', ':1.42'), false, 'mismatching sender');
            assertEq(callerAllowed(':1.42', ':1.42'), true, 'matching sender');
            assertEq(callerAllowed(':1.42', null), false, 'null appOwner');
            assertEq(callerAllowed(':1.42', ''), false, 'empty appOwner');
        },
    },
    {
        name: 'SerialCounter starts at 1 and increases monotonically',
        fn() {
            const counter = new SerialCounter();
            assertEq(counter.current, 0, 'initial value');
            assertEq(counter.next(), 1, 'first call is 1');
            assertEq(counter.next(), 2, 'second call is 2');
            assertEq(counter.current, 2, 'current tracks next');
            counter.reset();
            assertEq(counter.current, 0, 'reset resets to 0');
            assertEq(counter.next(), 1, 'next after reset is 1');
        },
    },
    {
        name: 'shellVersion accepts release and pre-release versions and rejects malformed input',
        fn() {
            assertEq(shellVersion('50.1'), '50.1', 'release version');
            assertEq(shellVersion('50.beta'), '50.beta', 'beta version');
            assertThrows(() => shellVersion(''), 'empty string');
            assertThrows(() => shellVersion('50'), 'missing minor');
            assertThrows(() => shellVersion(null), 'null value');
        },
    },
    {
        name: 'TokenCounter starts at 1, increments and wraps without ever yielding 0',
        fn() {
            const counter = new TokenCounter();
            assertEq(counter.current, 0, 'initial value');
            assertEq(counter.next(), 1, 'first token is 1');
            assertEq(counter.next(), 2, 'second token is 2');
            counter._current = 0xFFFFFFFF;
            assertEq(counter.next(), 1, 'wrap past 0xFFFFFFFF is 1');
            assertEq(counter.next(), 2, 'continues after the wrap');
        },
    },
    {
        name: 'windowIdentity prefers the GTK id, then the sandboxed id, and returns wm_class raw',
        fn() {
            const gtk = windowIdentity({
                get_gtk_application_id: () => 'org.gnome.TextEditor',
                get_sandboxed_app_id: () => 'ignored',
                get_wm_class: () => 'org.gnome.TextEditor',
            });
            assertEq(gtk.appId, 'org.gnome.TextEditor', 'gtk id preferred');
            assertEq(gtk.wmClass, 'org.gnome.TextEditor', 'wm_class raw');

            const sandboxed = windowIdentity({
                get_gtk_application_id: () => '',
                get_sandboxed_app_id: () => 'org.mozilla.firefox',
                get_wm_class: () => 'firefox_firefox',
            });
            assertEq(sandboxed.appId, 'org.mozilla.firefox', 'sandboxed fallback');
            assertEq(sandboxed.wmClass, 'firefox_firefox', 'wm_class fallback value');

            const none = windowIdentity({});
            assertEq(none.appId, '', 'no id at all');
            assertEq(none.wmClass, '', 'no wm_class at all');
        },
    },
    {
        name: 'validatePresentRequest applies §4.4 defaults and rejects every wrong shape',
        fn() {
            const empty = validatePresentRequest({});
            assertEq(empty.ok, true, 'empty dict accepted');
            assertEq(empty.request.mode, 'cursor', 'default mode');
            assertEq(empty.request.screen, 0, 'default screen');
            assertEq(empty.request.relX, 0.5, 'default rel_x');
            assertEq(empty.request.relY, 0.8, 'default rel_y');
            assertEq(empty.request.anchorX, 0, 'default anchor_x');
            assertEq(empty.request.anchorY, 0, 'default anchor_y');

            const full = validatePresentRequest({
                mode: new GLib.Variant('s', 'last-position'),
                anchor_x: new GLib.Variant('i', 10),
                anchor_y: new GLib.Variant('i', 20),
                screen: new GLib.Variant('i', 2),
                rel_x: new GLib.Variant('d', 0.25),
                rel_y: new GLib.Variant('d', 1.0),
            });
            assertEq(full.ok, true, 'full valid dict accepted');
            assertEq(full.request.mode, 'last-position', 'mode kept');
            assertEq(full.request.anchorX, 10, 'anchor_x kept');
            assertEq(full.request.anchorY, 20, 'anchor_y kept');
            assertEq(full.request.screen, 2, 'screen kept');
            assertEq(full.request.relX, 0.25, 'rel_x kept');
            assertEq(full.request.relY, 1.0, 'rel_y boundary accepted');

            const rejected = [
                ['unknown mode', {mode: new GLib.Variant('s', 'nowhere')}, 'mode'],
                ['mode of type i', {mode: new GLib.Variant('i', 3)}, 'mode'],
                ['rel_x -0.1', {rel_x: new GLib.Variant('d', -0.1)}, 'rel_x'],
                ['rel_x 1.1', {rel_x: new GLib.Variant('d', 1.1)}, 'rel_x'],
                ['rel_x NaN', {rel_x: new GLib.Variant('d', NaN)}, 'rel_x'],
                ['screen -1', {screen: new GLib.Variant('i', -1)}, 'screen'],
                ['anchor_x of type d', {anchor_x: new GLib.Variant('d', 0.5)}, 'anchor_x'],
            ];
            for (const [label, dict, key] of rejected) {
                const result = validatePresentRequest(dict);
                assertEq(result.ok, false, `${label} rejected`);
                assertEq(result.key, key, `${label} names ${key}`);
            }

            const unknownKey = validatePresentRequest({future_key: new GLib.Variant('s', 'x')});
            assertEq(unknownKey.ok, true, 'unknown keys are ignored');
            assertEq(unknownKey.request.mode, 'cursor', 'unknown key leaves defaults');
        },
    },
    {
        name: 'KEY_COMBOS maps the five wire names to keyval names in press order',
        fn() {
            assertEq(
                Object.keys(KEY_COMBOS).join(','),
                'shift-insert,ctrl-shift-insert,ctrl-v,ctrl-shift-v,none',
                'wire names'
            );
            assertEq(KEY_COMBOS['shift-insert'].join(','), 'KEY_Shift_L,KEY_Insert', 'shift-insert');
            assertEq(
                KEY_COMBOS['ctrl-shift-insert'].join(','),
                'KEY_Control_L,KEY_Shift_L,KEY_Insert',
                'ctrl-shift-insert'
            );
            assertEq(KEY_COMBOS['ctrl-v'].join(','), 'KEY_Control_L,KEY_v', 'ctrl-v');
            assertEq(KEY_COMBOS['ctrl-shift-v'].join(','), 'KEY_Control_L,KEY_Shift_L,KEY_v', 'ctrl-shift-v');
            assertEq(KEY_COMBOS['none'].length, 0, 'none is empty');
            assertEq(FOCUS_TIMEOUT_MS, 500, 'FOCUS_TIMEOUT_MS');
        },
    },
    {
        name: 'validateKeyCombo accepts the five wire names and rejects everything else',
        fn() {
            for (const combo of ['shift-insert', 'ctrl-shift-insert', 'ctrl-v', 'ctrl-shift-v', 'none'])
                assertEq(validateKeyCombo(combo), true, `${combo} accepted`);
            for (const bad of ['', 'Shift-Insert', 'ctrl+v', 'shift_insert', null, 5])
                assertEq(validateKeyCombo(bad), false, `${bad} rejected`);
        },
    },
    {
        name: 'sendGate sends only to the still-focused target outside a shell modal',
        fn() {
            assertEq(sendGate({focused: true, normalMode: true}), 'send', 'target focused');
            assertEq(sendGate({focused: false, normalMode: true}), 'refocus', 'focus moved during the wait');
            assertEq(sendGate({focused: true, normalMode: false}), 'abort', 'a modal rose');
            assertEq(sendGate({focused: false, normalMode: false}), 'abort', 'modal wins over focus');
        },
    },
    {
        name: 'modifierWait sends once modifiers lift, waits while held, times out at the limit',
        fn() {
            assertEq(modifierWait(false, 0), 'send', 'nothing held');
            assertEq(modifierWait(false, MODIFIER_WAIT_MS + 5), 'send', 'lifted late');
            assertEq(modifierWait(true, 0), 'wait', 'held');
            assertEq(modifierWait(true, MODIFIER_WAIT_MS - 1), 'wait', 'held below the limit');
            assertEq(modifierWait(true, MODIFIER_WAIT_MS), 'timeout', 'held at the limit');
        },
    },
    {
        name: 'pasteResult maps the three facts to the four result strings',
        fn() {
            assertEq(pasteResult({resolved: false, focused: false, combo: 'shift-insert'}), 'no-target', 'unresolved');
            assertEq(pasteResult({resolved: true, focused: false, combo: 'shift-insert'}), 'timeout', 'unfocused');
            assertEq(pasteResult({resolved: true, focused: true, combo: 'none'}), 'focused', 'none');
            assertEq(pasteResult({resolved: true, focused: true, combo: 'shift-insert'}), 'pasted', 'pasted');
        },
    },
    {
        name: 'isTerminal is false when any of its four conditions is false (S3 stale case)',
        fn() {
            const live = {
                tokenLive: true,
                tokenWindowFocused: true,
                currentFocusNonNull: true,
                purpose: 10,
                terminalPurpose: 10,
            };
            assertEq(isTerminal(live), true, 'all four true');
            for (const key of ['tokenLive', 'tokenWindowFocused', 'currentFocusNonNull'])
                assertEq(isTerminal({...live, [key]: false}), false, `${key} false`);
            // S3: `_purpose` stays TERMINAL after focus leaves for a window without a text-input context.
            assertEq(isTerminal({...live, currentFocusNonNull: false}), false, 'stale _purpose without currentFocus');
            assertEq(isTerminal({...live, purpose: 0}), false, 'purpose not terminal');
            // The Clutter value (12) must not match: _purpose holds the IBus one (10) — C-019.
            assertEq(isTerminal({...live, terminalPurpose: 12}), false, 'Clutter value must not match');
        },
    },
    {
        name: 'validatePanelIconState takes typed keys, ignores unknown ones and refuses a bad value',
        fn() {
            const v = (type, value) => new GLib.Variant(type, value);
            const good = validatePanelIconState({
                visible: v('b', true),
                paused: v('b', false),
                'ignore-next': v('b', true),
                icon: v('s', 'io.github.smlblr.Coppy-panel-symbolic'),
                label: v('s', 'copied text'),
                menu: v('as', ['Open Coppy', 'Pause capture', 'Ignore next copy', 'Preferences…', 'Quit']),
                extra: v('s', 'ignored'),
            });
            assert(good.ok, 'a full state is accepted');
            assertEq(good.state.visible, true, 'visible');
            assertEq(good.state.ignoreNext, true, 'ignore-next');
            assertEq(good.state.icon, 'io.github.smlblr.Coppy-panel-symbolic', 'icon');
            assertEq(good.state.menu.length, 5, 'menu');
            assert(!('extra' in good.state), 'unknown keys are dropped');
            assert(validatePanelIconState({}).ok, 'an empty state is a no-op, not an error');
            assertEq(validatePanelIconState({visible: v('b', false)}).state.visible, false, 'hide');

            for (const [key, value] of [
                ['visible', v('s', 'yes')],
                ['ignore-next', v('s', 'yes')],
                ['icon', v('s', '../etc/passwd')],
                ['icon', v('s', '/usr/share/x.svg')],
                ['icon', v('s', '')],
                ['label', v('s', 'a\nb')],
                ['label', v('s', 'x'.repeat(201))],
                ['menu', v('as', ['a', 'b', 'c', 'd'])],
                ['menu', v('as', ['a', 'b', 'c', 'd', ''])],
                ['menu', v('s', 'Open')],
            ]) {
                const result = validatePanelIconState({[key]: value});
                assert(!result.ok && result.key === key, `${key} ${value.print(false)} refused`);
            }
        },
    },
    {
        name: 'the panel signals and SetPanelIcon are in the exported interface',
        fn() {
            for (const member of ['PanelIconActivated', 'PanelMenuActivated', 'SetPanelIcon'])
                assert(INTERFACE_XML.includes(`name="${member}"`), `${member} exported`);
            assertEq(PROTOCOL_VERSION, 1, 'additions only: ProtocolVersion stays 1');
        },
    },
    {
        name: 'validateSlideExtraWidth accepts non-zero i16 and rejects zero or out of range',
        fn() {
            assertEq(validateSlideExtraWidth(400), 400, '400');
            assertEq(validateSlideExtraWidth(-400), -400, '-400');
            assertEq(validateSlideExtraWidth(32767), 32767, '32767');
            assertEq(validateSlideExtraWidth(-32767), -32767, '-32767');

            assertThrows(() => validateSlideExtraWidth(0), '0 rejected');
            assertThrows(() => validateSlideExtraWidth(32768), '32768 rejected');
            assertThrows(() => validateSlideExtraWidth(-32768), '-32768 rejected');
            assertThrows(() => validateSlideExtraWidth(10.5), 'float rejected');
            assertThrows(() => validateSlideExtraWidth('400'), 'string rejected');
            assertThrows(() => validateSlideExtraWidth(null), 'null rejected');
        },
    },
    {
        name: 'validateWriteSelection takes the three types at 0 and 1 MiB, refuses the rest',
        fn() {
            for (const mimeType of ['text/plain;charset=utf-8', 'image/png', 'text/uri-list']) {
                for (const length of [0, 1, 1048576]) {
                    const ok = validateWriteSelection(mimeType, length);
                    assertEq(ok.ok, true, `${mimeType} at ${length}`);
                }
            }

            const tooLarge = validateWriteSelection('text/plain;charset=utf-8', 1048577);
            assertEq(tooLarge.ok, false, '1048577 rejected');
            assertEq(tooLarge.error, TOO_LARGE_ERROR, '1048577 is TooLarge');

            for (const mimeType of ['text/plain', 'image/jpeg', '', 'TEXT/PLAIN;CHARSET=UTF-8']) {
                const bad = validateWriteSelection(mimeType, 4);
                assertEq(bad.ok, false, `${JSON.stringify(mimeType)} rejected`);
                assertEq(bad.error, INVALID_ARGUMENT_ERROR, `${JSON.stringify(mimeType)} is InvalidArgument`);
            }
        },
    },
    {
        name: 'focusTargetFor answers 0 for no window or the app, a fresh token otherwise',
        fn() {
            assertEq(JSON.stringify(focusTargetFor({focusWindow: null, isAppWindow: false, tokens: new TokenCounter()})),
                '{"token":0,"appId":"","wmClass":""}', 'null window');

            const win = {
                get_gtk_application_id: () => 'io.github.smlblr.CoppyTestOne',
                get_wm_class: () => 'FocusOne',
            };
            assertEq(JSON.stringify(focusTargetFor({focusWindow: win, isAppWindow: true, tokens: new TokenCounter()})),
                '{"token":0,"appId":"","wmClass":""}', 'window of the app');

            const tokens = new TokenCounter();
            const first = focusTargetFor({focusWindow: win, isAppWindow: false, tokens});
            assertEq(first.token, 1, 'fresh token');
            assertEq(first.appId, 'io.github.smlblr.CoppyTestOne', 'appId from the window');
            assertEq(first.wmClass, 'FocusOne', 'wmClass from the window');
            const second = focusTargetFor({focusWindow: win, isAppWindow: false, tokens});
            assertEq(second.token, 2, 'the next call mints a newer token');
        },
    },
    {
        name: 'PendingPress replays the kept press when the app is ready in time',
        fn() {
            const pending = new PendingPress();
            const press = {token: 7, x: 10, y: 20, appId: 'org.gnome.TextEditor', wmClass: 'gedit'};
            assertEq(pending.start(press, 1000), true, 'kept');
            assertEq(pending.pending, true, 'pending');
            assertEq(JSON.stringify(pending.nameAppeared(1000 + 4999, 7)), JSON.stringify(press), 'replayed whole');
            assertEq(pending.pending, false, 'cleared by the replay');
            assertEq(pending.nameAppeared(1000 + 5000, 7), null, 'nothing left to replay');
        },
    },
    {
        name: 'PendingPress drops a press that the app answers after the limit, even before the timer ran',
        fn() {
            const pending = new PendingPress();
            pending.start({token: 1, x: 0, y: 0, appId: '', wmClass: ''}, 0);
            assertEq(pending.nameAppeared(5001, 1), null, 'late');
            assertEq(pending.pending, false, 'late press is gone');
        },
    },
    {
        name: 'PendingPress ignores a press while one waits and keeps the first',
        fn() {
            const pending = new PendingPress();
            assertEq(pending.start({token: 1, x: 1, y: 1, appId: 'a', wmClass: 'a'}, 0), true, 'first kept');
            assertEq(pending.start({token: 2, x: 2, y: 2, appId: 'b', wmClass: 'b'}, 10), false, 'second ignored');
            assertEq(pending.nameAppeared(20, 1).x, 1, 'the first press is the one replayed');
        },
    },
    {
        name: 'PendingPress clear and timedOut empty it, and timedOut says whether it dropped one',
        fn() {
            const pending = new PendingPress();
            pending.start({token: 1, x: 0, y: 0, appId: '', wmClass: ''}, 0);
            pending.clear();
            assertEq(pending.nameAppeared(1, 1), null, 'cleared press never replays');
            assertEq(pending.timedOut(), false, 'nothing to drop');
            pending.start({token: 1, x: 0, y: 0, appId: '', wmClass: ''}, 0);
            assertEq(pending.timedOut(), true, 'dropped one');
            assertEq(pending.pending, false, 'empty after timedOut');
            assertEq(pending.start({token: 2, x: 0, y: 0, appId: '', wmClass: ''}, 9), true, 'free again');
        },
    },
    {
        name: 'PendingPress sends token 0 and no identity when the press\'s window went away meanwhile',
        fn() {
            const pending = new PendingPress();
            pending.start({token: 7, x: 30, y: 40, appId: 'org.gnome.TextEditor', wmClass: 'gedit'}, 0);
            const out = pending.nameAppeared(100, 0);
            assertEq(JSON.stringify(out), JSON.stringify({token: 0, x: 30, y: 40, appId: '', wmClass: ''}),
                'pointer kept, target forgotten');
            pending.start({token: 0, x: 1, y: 2, appId: '', wmClass: ''}, 0);
            assertEq(pending.nameAppeared(100, 0).token, 0, 'a press with no focus stays 0');
        },
    },
];
