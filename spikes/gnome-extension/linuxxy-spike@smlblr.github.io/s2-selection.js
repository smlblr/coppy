// Spike S2 — can the shell own a multi-type clipboard with no focused Linuxxy window, serving
// every type without holding the bytes? (TASK-0.3.3; PROJECT-PLAN §2.5, §2.3, §4.3.)
//
// Ground truth read from the installed GNOME Shell 50.1 / Mutter 50 and Mutter's
// `src/core/meta-selection-source.c`: `MetaSelectionSourceClass` has the virtual methods
// `read_async(source, mimetype, cancellable, callback, user_data)`, `read_finish(source, result,
// error)` and `get_mimetypes(source)`, plus the `activated`/`deactivated` signals; ownership goes
// through `global.display.get_selection().set_owner(Meta.SelectionType.SELECTION_CLIPBOARD, src)`.
//
// The subclass is registered lazily, inside `setSubclass()`, because GJS refuses the whole class
// when a vfunc takes a callback — the attempt itself is the measurement (S2's answer).
import Gio from 'gi://Gio';
import GioUnix from 'gi://GioUnix';
import GLib from 'gi://GLib';
import GObject from 'gi://GObject';
import Clutter from 'gi://Clutter';
import Meta from 'gi://Meta';

const S2_DEST = 'io.github.smlblr.LinuxxySpike.S2';
const S2_PATH = '/io/github/smlblr/LinuxxySpike/S2';
const S2_IFACE = 'io.github.smlblr.LinuxxySpike.S2';

/** Build the multi-type source, or return the reason GJS would not. */
function createSubclass(mimetypes) {
    try {
        const LinuxxyS2Source = GObject.registerClass(
            {GTypeName: 'LinuxxySpikeS2Source'},
            class LinuxxyS2Source extends Meta.SelectionSource {
                _init(mimes) {
                    super._init();
                    this._mimetypes = mimes;
                    this._streams = new Map();
                    this._counter = 0;
                }

                vfunc_get_mimetypes() {
                    return this._mimetypes;
                }

                vfunc_read_async(mimetype, cancellable, callback) {
                    const task = Gio.Task.new(this, cancellable, callback);
                    if (!this._mimetypes.includes(mimetype)) {
                        task.return_new_error_literal(
                            Gio.IOErrorEnum,
                            Gio.IOErrorEnum.FAILED,
                            `mimetype not offered by the spike: ${mimetype}`
                        );
                        return;
                    }
                    const key = `${mimetype}#${this._counter++}`;
                    task.set_name(key);
                    this._open(mimetype, cancellable, (error, fd) => {
                        if (error) {
                            task.return_new_error_literal(
                                Gio.IOErrorEnum,
                                Gio.IOErrorEnum.FAILED,
                                `spike app side: ${error.message}`
                            );
                            return;
                        }
                        this._streams.set(key, GioUnix.InputStream.new(fd, true));
                        task.return_boolean(true);
                    });
                }

                vfunc_read_finish(result) {
                    result.propagate_boolean();
                    const key = result.get_name();
                    const stream = this._streams.get(key);
                    this._streams.delete(key);
                    return stream;
                }

                _open(mimetype, cancellable, callback) {
                    Gio.DBus.session.call_with_unix_fd_list(
                        S2_DEST,
                        S2_PATH,
                        S2_IFACE,
                        'S2Open',
                        new GLib.Variant('(s)', [mimetype]),
                        new GLib.VariantType('(h)'),
                        Gio.DBusCallFlags.NONE,
                        5000,
                        null,
                        cancellable,
                        (connection, result) => {
                            try {
                                const [, fds] = connection.call_with_unix_fd_list_finish(result);
                                callback(null, fds.get(0));
                            } catch (error) {
                                callback(error, -1);
                            }
                        }
                    );
                }
            }
        );
        return {source: new LinuxxyS2Source(mimetypes)};
    } catch (error) {
        return {error: error.message ?? String(error)};
    }
}

export default class S2Selection {
    constructor() {
        this._source = null;
        this._deactivatedId = 0;
        this._subclassError = '';
        this._keyboardDevice = null;
    }

    get interface() {
        return {
            S2SetSubclass: mimes => this.setSubclass(mimes),
            S2SetMemory: (mime, text) => this.setMemory(mime, text),
            S2SetMemoryFile: (mime, path) => this.setMemoryFile(mime, path),
            S2Release: () => this.release(),
            S2Status: () => this.status(),
            S2Mimetypes: () => this.mimetypes(),
            S2Keyboard: () => this.virtualKeyboard(),
            S2Read: mime => this.read(mime),
            S2ReadResult: () => this.readResult(),
        };
    }

    destroy() {
        this.release();
        this._keyboardDevice = null;
    }

    /** Own CLIPBOARD with the multi-type subclass — or report that GJS will not build it. */
    setSubclass(mimes) {
        this.release();
        const attempt = createSubclass(mimes);
        if (attempt.error) {
            this._subclassError = attempt.error;
            console.log(`s2 subclass failed: ${attempt.error}`);
            return `s2 owner=none subclass_error=${attempt.error}`;
        }
        this._subclassError = '';
        this._source = attempt.source;
        this._deactivatedId = this._source.connect('deactivated', () => {
            console.log('s2 source deactivated — another client took the clipboard');
            if (this._deactivatedId) {
                this._source.disconnect(this._deactivatedId);
                this._deactivatedId = 0;
            }
            this._source = null;
        });
        global.display
            .get_selection()
            .set_owner(Meta.SelectionType.SELECTION_CLIPBOARD, this._source);
        return `s2 owner=subclass mimes=${mimes.join(',')}`;
    }

    /** Own CLIPBOARD with Meta.SelectionSourceMemory — one type, the fallback's baseline. */
    setMemory(mime, text) {
        this.release();
        this._source = Meta.SelectionSourceMemory.new(mime, new GLib.Bytes(text));
        global.display
            .get_selection()
            .set_owner(Meta.SelectionType.SELECTION_CLIPBOARD, this._source);
        return `s2 owner=memory mime=${mime} bytes=${text.length}`;
    }

    /** The same, from a file: this is where the fallback's cost shows (the shell holds the bytes). */
    setMemoryFile(mime, path) {
        const [ok, contents] = GLib.file_get_contents(path);
        if (!ok)
            return `s2 owner=none read_error=${path}`;
        this.release();
        this._source = Meta.SelectionSourceMemory.new(mime, new GLib.Bytes(contents));
        global.display
            .get_selection()
            .set_owner(Meta.SelectionType.SELECTION_CLIPBOARD, this._source);
        return `s2 owner=memory mime=${mime} bytes=${contents.length}`;
    }

    release() {
        if (!this._source)
            return;
        global.display
            .get_selection()
            .unset_owner(Meta.SelectionType.SELECTION_CLIPBOARD, this._source);
        if (this._deactivatedId) {
            this._source.disconnect(this._deactivatedId);
            this._deactivatedId = 0;
        }
        this._source = null;
    }

    status() {
        if (!this._source)
            return `s2 status owner=none subclass_error=${this._subclassError}`;
        return `s2 status owner=set mimes=${this._source.get_mimetypes().join(',')}`;
    }

    /** What the compositor would offer a client: the authoritative type list. */
    mimetypes() {
        const mimes = global.display
            .get_selection()
            .get_mimetypes(Meta.SelectionType.SELECTION_CLIPBOARD);
        return `s2 mimetypes=${(mimes ?? []).join(',')}`;
    }

    /**
     * The headless seat has no keyboard, so no client (`wl-paste`, a GTK reader) may read the
     * clipboard. This gives the seat one, so a real client can.
     */
    virtualKeyboard() {
        const seat = Clutter.get_default_backend().get_default_seat();
        if (!this._keyboardDevice)
            this._keyboardDevice = seat.create_virtual_device(Clutter.InputDeviceType.KEYBOARD_DEVICE);
        return 's2 keyboard=created';
    }

    /**
     * Start reading the selection through Mutter's own transfer path into a pipe the app side is
     * draining; the outcome lands in `S2ReadResult`, and the runner asks the app side to dump the
     * received bytes. (The shell must not call `S2SinkDump` itself: its reply never reaches a GJS
     * caller — measured, TASK-0.3.3.)
     */
    read(mime) {
        this._lastRead = '';
        console.log(`s2 read: start mime=${mime}`);
        this._sinkFd((error, fd) => {
            if (error) {
                console.log(`s2 read: sink fd failed: ${error.message}`);
                this._lastRead = `s2 read error=${error.message}`;
                return;
            }
            console.log(`s2 read: got sink fd ${fd}, transferring`);
            global.display
                .get_selection()
                .transfer_async(
                    Meta.SelectionType.SELECTION_CLIPBOARD,
                    mime,
                    -1,
                    GioUnix.OutputStream.new(fd, true),
                    null,
                    (selection, result) => {
                        try {
                            const transferred = selection.transfer_finish(result);
                            console.log(`s2 read: transferred=${transferred}`);
                            this._lastRead = `s2 read mime=${mime} transferred=${transferred}`;
                        } catch (transferError) {
                            console.log(`s2 read: transfer failed: ${transferError.message}`);
                            this._lastRead = `s2 read error=${transferError.message}`;
                        }
                    }
                );
        });
        return `s2 read started mime=${mime}`;
    }

    readResult() {
        return this._lastRead || 's2 read pending';
    }

    /** The app side hands back the write end of a fresh pipe it is draining. */
    _sinkFd(callback) {
        Gio.DBus.session.call_with_unix_fd_list(
            S2_DEST,
            S2_PATH,
            S2_IFACE,
            'S2Sink',
            null,
            new GLib.VariantType('(h)'),
            Gio.DBusCallFlags.NONE,
            5000,
            null,
            null,
            (connection, result) => {
                try {
                    const [, fds] = connection.call_with_unix_fd_list_finish(result);
                    callback(null, fds.get(0));
                } catch (error) {
                    callback(error, -1);
                }
            }
        );
    }
}
