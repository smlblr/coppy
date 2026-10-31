"""One process, one clock: N times `StartServiceByName` → the app owns its name (PROJECT-PLAN §14, TASK-4.2.4).

Run by measure-cold-start.sh on a bus whose service file starts the release binary:
  cold-start-probe.py <runs> <exec> <out.json> [--evict PATH ...]
Each run: the app is stopped (SIGTERM, wait for the name to vanish and the process to exit, then 200 ms),
`NameOwnerChanged` is subscribed before the call, `time.monotonic_ns()` is read just before the call is sent
and in the signal's callback. Sample 0 is the cold-cache run when `--evict` names files: their pages are
dropped (posix_fadvise DONTNEED, no root) before it. System python only (needs `gi`).
"""
import json
import os
import signal
import sys
import time

import gi

gi.require_version("Gio", "2.0")
from gi.repository import Gio, GLib  # noqa: E402

NAME = "io.github.smlblr.Coppy"
runs, exec_path, out = int(sys.argv[1]), sys.argv[2], sys.argv[3]
evict = sys.argv[sys.argv.index("--evict") + 1:] if "--evict" in sys.argv else []

bus = Gio.bus_get_sync(Gio.BusType.SESSION, None)
services = os.path.join(os.environ.get("XDG_DATA_HOME") or os.path.expanduser("~/.local/share"), "dbus-1", "services")
os.makedirs(services, exist_ok=True)
with open(os.path.join(services, NAME + ".service"), "w") as f:
    f.write(f"[D-BUS Service]\nName={NAME}\nExec={exec_path}\n")


def call(member, params=None, sig=None):
    return bus.call_sync("org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus", member,
                         GLib.Variant(sig, params) if sig else None, None, Gio.DBusCallFlags.NONE, 30000, None)


call("ReloadConfig")


def owner_pid():
    try:
        return call("GetConnectionUnixProcessID", (NAME,), "(s)").unpack()[0]
    except GLib.Error:
        return None


def stop_app():
    pid = owner_pid()
    if pid is None:
        return
    os.kill(pid, signal.SIGTERM)
    deadline = time.monotonic() + 15
    while time.monotonic() < deadline and (owner_pid() is not None or os.path.exists(f"/proc/{pid}")):
        time.sleep(0.02)
    if owner_pid() is not None or os.path.exists(f"/proc/{pid}"):
        raise SystemExit("the app did not stop")
    time.sleep(0.2)


def drop_pages(paths):
    dropped = 0
    for path in paths:
        try:
            fd = os.open(path, os.O_RDONLY)
        except OSError:
            continue
        try:
            os.posix_fadvise(fd, 0, 0, os.POSIX_FADV_DONTNEED)
            dropped += 1
        finally:
            os.close(fd)
    return dropped


def mapped_files(pid):
    seen = set()
    with open(f"/proc/{pid}/maps") as maps:
        for line in maps:
            parts = line.split(None, 5)
            if len(parts) == 6 and parts[5].startswith("/"):
                seen.add(parts[5].strip())
    return sorted(seen)


def files_under(paths):
    out_files = []
    for path in paths:
        if os.path.isdir(path):
            for root, _dirs, names in os.walk(path):
                out_files += [os.path.join(root, n) for n in names]
        else:
            out_files.append(path)
    return out_files


def one_run():
    loop = GLib.MainLoop()
    stamp = {}

    def on_owner(_conn, _sender, _path, _iface, _signal, params):
        _name, _old, new = params.unpack()
        if new and "owned" not in stamp:
            stamp["owned"] = time.monotonic_ns()
            if "reply" in stamp:
                loop.quit()

    sub = bus.signal_subscribe("org.freedesktop.DBus", "org.freedesktop.DBus", "NameOwnerChanged",
                               "/org/freedesktop/DBus", NAME, Gio.DBusSignalFlags.NONE, on_owner)

    def on_reply(conn, res):
        stamp["reply"] = time.monotonic_ns()
        try:
            conn.call_finish(res)
        except GLib.Error as err:
            stamp["error"] = err.message
            loop.quit()
        if "owned" in stamp:
            loop.quit()

    GLib.timeout_add_seconds(20, lambda: (stamp.setdefault("error", "timeout"), loop.quit(), False)[-1])
    stamp["sent"] = time.monotonic_ns()
    bus.call("org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus", "StartServiceByName",
             GLib.Variant("(su)", (NAME, 0)), None, Gio.DBusCallFlags.NONE, 20000, None, on_reply)
    loop.run()
    bus.signal_unsubscribe(sub)
    if "error" in stamp:
        raise SystemExit(f"StartServiceByName: {stamp['error']}")
    return (stamp["owned"] - stamp["sent"]) / 1e6, (stamp["reply"] - stamp["sent"]) / 1e6


def conditions():
    load = open("/proc/loadavg").read().split()[:3]
    governor = open("/sys/devices/system/cpu/cpu0/cpufreq/scaling_governor").read().strip()
    top = os.popen("ps -eo pcpu=,comm= --sort=-pcpu | head -6").read().split("\n")[:5]
    return {"load": load, "governor": governor, "top": [" ".join(t.split()) for t in top if t.strip()]}


before = conditions()
samples, replies, cold = [], [], None
# Learn what the app maps once (libraries, binary), so the cold-cache run can drop exactly those.
if evict:
    one_run()
    time.sleep(1.0)
    pid = owner_pid()
    paths = files_under(evict) + mapped_files(pid)
    stop_app()
    dropped = drop_pages(paths)
    cold_ms, cold_reply_ms = one_run()
    cold = {"owned_ms": cold_ms, "reply_ms": cold_reply_ms, "files_dropped": dropped, "files": len(paths)}
    time.sleep(1.0)
    stop_app()
for _ in range(runs):
    owned_ms, reply_ms = one_run()
    samples.append(owned_ms)
    replies.append(reply_ms)
    time.sleep(1.0)  # let the start-up finish its first work before the stop: a stop mid-init is not a normal start
    stop_app()


def pct(values, p):
    s = sorted(values)
    return s[min(len(s) - 1, int(len(s) * p))]


json.dump({
    "runs": runs, "owned_ms": samples, "reply_ms": replies, "cold_cache": cold,
    "p50": pct(samples, 0.50), "p95": pct(samples, 0.95), "max": max(samples),
    "conditions": [before, conditions()],
}, open(out, "w"), indent=1)
print(f"cold start -> name owned: n={runs} P50 {pct(samples, 0.5):.1f} ms, P95 {pct(samples, 0.95):.1f} ms, max {max(samples):.1f} ms")
