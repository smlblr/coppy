// Spike S1 — can the extension place the app's popup with `Meta.Window.move_frame` before its
// first painted frame, and at which moment? (TASK-0.3.2; PROJECT-PLAN §2.5, §5.9.)
//
// Every name here was read from the installed GNOME Shell 50.1 / Mutter 50, not recalled:
// `Meta.Window.move_frame(user_op, x, y)`, the `shown` signal on `Meta.Window`, `first-frame` on
// `Meta.WindowActor`, `window-created` on `Meta.Display`, `global.compositor.get_laters()` with
// `Meta.LaterType.BEFORE_REDRAW` (as js/ui/main.js uses it), and `Main.layoutManager.monitors` /
// `getWorkAreaForMonitor()` (as js/ui/layout.js builds them).
import Clutter from 'gi://Clutter';
import GLib from 'gi://GLib';
import Meta from 'gi://Meta';

import * as Main from 'resource:///org/gnome/shell/ui/main.js';

const APP_ID = 'io.github.smlblr.Linuxxy';
const POPUP_TITLE = 'linuxxy-popup';
const MOMENTS = ['window-created', 'shown', 'first-frame', 'later'];

export default class S1Placement {
    constructor() {
        this._arm = null;
        this._pointerDevice = null;
    }

    get interface() {
        return {
            S1Monitors: () => this.monitors(),
            S1Arm: (moment, x, y) => this.arm(moment, x, y),
            S1Disarm: () => this.disarm(),
            S1State: () => this.state(),
        };
    }

    destroy() {
        this.disarm();
        this._pointerDevice = null;
    }

    /** What the tracked window looks like right now — the spike's own view for the run log. */
    state() {
        if (!this._win)
            return 's1 state no-window';
        const win = this._win;
        const rect = win.get_frame_rect();
        const actor = win.get_compositor_private();
        const actorState = actor
            ? `mapped=${actor.mapped} visible=${actor.visible} paint=${actor.get_paint_visibility()}`
            : 'none';
        return (
            `s1 state mapped=${win.mapped} frame=${rect.x},${rect.y},${rect.width}x${rect.height} ` +
            `actor=${actorState} placed=${this._placed} first_frame=${this._firstFrame ?? 'none'}`
        );
    }

    /** The monitor layout the run script derives its pointer positions from. */
    monitors() {
        const parts = Main.layoutManager.monitors.map(
            m => `${m.index}:${m.x},${m.y},${m.width},${m.height},${global.display.get_monitor_scale(m.index)}`
        );
        return `s1 monitors primary=${Main.layoutManager.primaryIndex} monitors=${parts.join(';')}`;
    }

    /**
     * Place the next matching window at `(x, y)` — a pointer position, as `popup-position = cursor`
     * defines it (PROJECT-PLAN §5.9: top-left at the pointer, kept inside the monitor's work area).
     */
    arm(moment, x, y) {
        this.disarm();
        if (!MOMENTS.includes(moment))
            throw new Error(`unknown S1 moment ${moment}`);

        this._arm = { moment, pointer: [x, y] };
        // The compositor applies the motion asynchronously, so the immediate readback is not the
        // answer — the place-time `pointer_readback` in the context line is (TASK-0.3.2).
        const immediate = this._movePointer(x, y);
        // A headless shell starts in the overview, where window actors stay unmapped and never
        // paint — leave it, or `first-frame` never comes (TASK-0.3.2).
        if (Main.overview.visible)
            Main.overview.hide();
        this._windowCreatedId = global.display.connect(
            'window-created',
            (_display, win) => this._onWindowCreated(win)
        );
        console.log(
            `s1 arm moment=${moment} pointer=${x},${y} pointer_immediate=${immediate} ${this.monitors()}`
        );
    }

    disarm() {
        if (this._windowCreatedId) {
            global.display.disconnect(this._windowCreatedId);
            this._windowCreatedId = 0;
        }
        if (this._handlers) {
            for (const [object, id] of this._handlers)
                object.disconnect(id);
        }
        if (this._laterId) {
            global.compositor.get_laters().remove(this._laterId);
            this._laterId = 0;
        }
        this._arm = null;
        this._handlers = [];
        this._win = null;
        this._actor = null;
        this._placed = false;
        this._target = null;
        this._targetInfo = '';
        this._identityAtCreate = '';
        this._firstFrame = null;
        this._actorAtFirstFrame = null;
    }

    _movePointer(x, y) {
        const seat = Clutter.get_default_backend().get_default_seat();
        if (!this._pointerDevice)
            this._pointerDevice = seat.create_virtual_device(Clutter.InputDeviceType.POINTER_DEVICE);
        const [beforeX, beforeY] = global.get_pointer();
        this._pointerDevice.notify_absolute_motion(global.get_current_time(), x, y);
        let [afterX, afterY] = global.get_pointer();
        let mechanism = 'notify_absolute_motion';
        if (Math.abs(afterX - x) > 1 || Math.abs(afterY - y) > 1) {
            // The virtual device does not move the pointer in the standalone headless shell; the
            // seat's warp is the second mechanism to try (TASK-0.3.2).
            seat.warp_pointer(x, y);
            [afterX, afterY] = global.get_pointer();
            mechanism = 'warp_pointer';
        }
        const confirmed = Math.abs(afterX - x) <= 1 && Math.abs(afterY - y) <= 1;
        console.log(
            `s1 pointer requested=${x},${y} before=${beforeX},${beforeY} after=${afterX},${afterY} ` +
                `mechanism=${mechanism} immediate=${confirmed}`
        );
        return confirmed;
    }

    _onWindowCreated(win) {
        if (!this._arm || this._win || win.is_override_redirect())
            return;
        // The app's identity is not known yet at this moment — on GNOME 50 the xdg_toplevel's
        // app_id and title arrive with the first commit, after `window-created`. So the spike takes
        // the one window created while armed (the runner starts exactly one app in an empty shell)
        // and records the identity it sees here and at the first frame, instead of filtering.
        this._win = win;
        this._actor = win.get_compositor_private();
        this._identityAtCreate =
            `app_id=${win.get_gtk_application_id() ?? ''} title=${win.get_title() ?? ''}`;
        console.log(`s1 window created ${this._identityAtCreate} moment=${this._arm.moment}`);
        if (!this._actor) {
            console.log(`s1 error moment=${this._arm.moment} no compositor actor yet`);
            return;
        }
        this._handlers.push([this._actor, this._actor.connect('first-frame', () => this._onFirstFrame())]);
        this._handlers.push([win, win.connect('shown', () => this._place('shown'))]);
        if (this._arm.moment === 'window-created')
            this._place('window-created');
    }

    _place(moment) {
        if (!this._arm || this._arm.moment !== moment || this._placed)
            return;
        this._placed = true;
        const ambient = this._computeTarget();
        this._target = ambient.target;
        const [px, py] = global.get_pointer();
        this._targetInfo =
            `monitor=${ambient.monitor} work_area=${ambient.work.x},${ambient.work.y},` +
            `${ambient.work.width},${ambient.work.height} pointer_readback=${px},${py} ` +
            `size_at_move=${ambient.size.width}x${ambient.size.height}`;
        this._win.move_frame(true, ambient.target.x, ambient.target.y);
    }

    /**
     * PROJECT-PLAN §5.9 `cursor`: the top-left at the pointer, clamped into the work area of the
     * monitor under the pointer. The window's size at this moment decides the clamp — recording it
     * is part of the S1 answer, because at `window-created` the first buffer has not arrived yet.
     */
    _computeTarget() {
        const [px, py] = this._arm.pointer;
        const monitors = Main.layoutManager.monitors;
        const monitor = monitors.find(m => px >= m.x && px < m.x + m.width && py >= m.y && py < m.y + m.height);
        const index = monitor ? monitor.index : Main.layoutManager.primaryIndex;
        const work = Main.layoutManager.getWorkAreaForMonitor(index);
        const rect = this._win.get_frame_rect();
        const x = Math.min(Math.max(px, work.x), work.x + work.width - rect.width);
        const y = Math.min(Math.max(py, work.y), work.y + work.height - rect.height);
        return { target: { x, y }, monitor: index, work, size: rect };
    }

    _onFirstFrame() {
        if (this._firstFrame)
            return;
        const rect = this._win.get_frame_rect();
        this._firstFrame = [rect.x, rect.y];
        this._actorAtFirstFrame = this._actor.get_position();
        if (this._arm.moment === 'first-frame')
            this._place('first-frame');
        // "After the first frame, one BEFORE_REDRAW later" — the late-but-visible baseline (d).
        this._laterId = global.compositor.get_laters().add(Meta.LaterType.BEFORE_REDRAW, () => {
            this._laterId = 0;
            if (!this._arm)
                return GLib.SOURCE_REMOVE;
            if (this._arm.moment === 'later')
                this._place('later');
            this._report();
            return GLib.SOURCE_REMOVE;
        });
    }

    _report() {
        const moment = this._arm.moment;
        const target = this._target ? `${this._target.x},${this._target.y}` : 'none';
        const first = this._firstFrame ? `${this._firstFrame[0]},${this._firstFrame[1]}` : 'none';
        const later = this._win.get_frame_rect();
        const appId = this._win.get_gtk_application_id();
        const title = this._win.get_title();
        const matched = appId === APP_ID || title === POPUP_TITLE;
        console.log(`s1 moment=${moment} target=${target} first_frame=${first} later=${later.x},${later.y}`);
        console.log(
            `s1 context moment=${moment} placed=${this._placed} ${this._targetInfo} ` +
                `actor_first_frame=${this._actorAtFirstFrame} later_size=${later.width}x${later.height} ` +
                `identity_at_create=[${this._identityAtCreate}] ` +
                `identity_at_first_frame=[app_id=${appId ?? ''} title=${title ?? ''}] ` +
                `identity_matched=${matched}`
        );
        this.disarm();
    }
}
