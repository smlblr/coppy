// Spike S4 — does a large clipboard payload stream through `transfer_async` into a pipe without
// stalling the shell? (TASK-0.3.5; PROJECT-PLAN §2.5, §2.3, §14.)
//
// The shape is the product's `ReadSelection`: the app passes a pipe's write end over D-Bus and the
// extension hands it to Mutter, which streams the selection straight into it. This module adds the
// measurement: a continuously animated actor so the stage really repaints, `after-paint` frame
// intervals, and the handler time of the transfer call.
import Clutter from 'gi://Clutter';
import Gio from 'gi://Gio';
import GioUnix from 'gi://GioUnix';
import GLib from 'gi://GLib';
import Meta from 'gi://Meta';
import St from 'gi://St';

const SAMPLE_LIMIT = 20000;

export default class S4Stream {
    constructor() {
        this._actor = null;
        this._frames = [];
        this._lastPaint = 0;
        this._paintId = 0;
        this._handlers = [];
        this._transfers = 0;
    }

    get interface() {
        return {
            S4Animate: () => this.animate(),
            S4Stop: () => this.stop(),
            S4Reset: () => this.reset(),
            S4Read: (mime, fd) => this.read(mime, fd),
            S4Stats: () => this.stats(),
            S4Types: () => this.types(),
        };
    }

    destroy() {
        this.stop();
    }

    /** Keep the stage busy: without motion a headless shell repaints nothing and frame numbers lie. */
    animate() {
        if (!this._actor) {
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
            this._lastPaint = GLib.get_monotonic_time();
            this._paintId = global.stage.connect('after-paint', () => this._onPaint());
        }
        return `s4 animate=on frames=${this._frames.length}`;
    }

    stop() {
        if (this._paintId) {
            global.stage.disconnect(this._paintId);
            this._paintId = 0;
        }
        if (this._actor) {
            this._actor.destroy();
            this._actor = null;
        }
        return `s4 animate=off frames=${this._frames.length}`;
    }

    reset() {
        this._frames = [];
        this._transfers = 0;
        this._handlerMax = 0;
        return 's4 reset';
    }

    _onPaint() {
        const now = GLib.get_monotonic_time();
        const delta = now - this._lastPaint;
        this._lastPaint = now;
        if (this._frames.length < SAMPLE_LIMIT)
            this._frames.push(delta);
    }

    /**
     * `transfer_async` into the fd the app supplied. The method returns as soon as Mutter owns the
     * copy; the app side counts the bytes. The handler time is what §14 bounds.
     */
    read(mime, fd) {
        const started = GLib.get_monotonic_time();
        const stream = GioUnix.OutputStream.new(fd, true);
        global.display
            .get_selection()
            .transfer_async(
                Meta.SelectionType.SELECTION_CLIPBOARD,
                mime,
                -1,
                stream,
                null,
                (selection, result) => {
                    try {
                        selection.transfer_finish(result);
                        console.log(`s4 transfer finished mime=${mime}`);
                    } catch (error) {
                        console.log(`s4 transfer error=${error.message}`);
                    }
                }
            );
        const elapsed = GLib.get_monotonic_time() - started;
        this._transfers += 1;
        this._handlerMax = Math.max(this._handlerMax ?? 0, elapsed);
        return BigInt(elapsed);
    }

    types() {
        const mimes = global.display
            .get_selection()
            .get_mimetypes(Meta.SelectionType.SELECTION_CLIPBOARD);
        return `s4 types=${(mimes ?? []).join(',')}`;
    }

    stats() {
        const frames = [...this._frames].sort((a, b) => a - b);
        const pick = p => (frames.length ? frames[Math.min(frames.length - 1, Math.floor(frames.length * p))] : 0);
        const handler = this._handlerMax ?? 0;
        return (
            `s4 stats frames=${frames.length} frame_us_p50=${pick(0.5)} frame_us_p95=${pick(0.95)} ` +
            `frame_us_max=${frames.length ? frames[frames.length - 1] : 0} ` +
            `handler_us_max=${handler} transfers=${this._transfers}`
        );
    }
}
