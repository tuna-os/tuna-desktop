#!/usr/bin/python3
"""Write one frame of a monitor, as the compositor's screen cast streams it.

Usage: cast-shot.py PNG [CONNECTOR]   (default Meta-0, GNOME's virtual monitor)

org.gnome.Mutter.ScreenCast: CreateSession, RecordMonitor (no cursor),
Start, then the first PipeWire buffer through gst-launch-1.0 into PNG.
Both GNOME Shell and Tuna Desktop serve this API. Under GNOME it runs
outside the shell's own process: the shell's main loop must stay free to
answer, and to paint the frames the cast sends (blur.js queues redraws
until this exits).
"""
import subprocess
import sys

from gi.repository import Gio, GLib

CAST = "org.gnome.Mutter.ScreenCast"
bus = Gio.bus_get_sync(Gio.BusType.SESSION)


def call(path, iface, method, params):
    return bus.call_sync(CAST, path, f"{CAST}{iface}", method, params, None,
                         Gio.DBusCallFlags.NONE, 10000, None).unpack()


(session,) = call("/org/gnome/Mutter/ScreenCast", "", "CreateSession",
                  GLib.Variant("(a{sv})", ({},)))
(stream,) = call(session, ".Session", "RecordMonitor",
                 GLib.Variant("(sa{sv})", (sys.argv[2] if len(sys.argv) > 2 else "Meta-0", {"cursor-mode": GLib.Variant("u", 0)})))
node = []
loop = GLib.MainLoop()


def added(_c, _s, _p, _i, _n, args):
    node.append(args.unpack()[0])
    loop.quit()


bus.signal_subscribe(CAST, f"{CAST}.Stream", "PipeWireStreamAdded", stream, None,
                     Gio.DBusSignalFlags.NONE, added)
call(session, ".Session", "Start", None)
GLib.timeout_add_seconds(10, loop.quit)
loop.run()
if not node:
    sys.exit("the screen cast stream never appeared")
subprocess.run(["gst-launch-1.0", "-q", "pipewiresrc", f"path={node[0]}", "num-buffers=1",
                "!", "videoconvert", "!", "pngenc", "!", "filesink", f"location={sys.argv[1]}"],
               check=True, timeout=30)
call(session, ".Session", "Stop", None)
