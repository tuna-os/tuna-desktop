#!/usr/bin/python3
"""A GTK 3 X11 window with a text entry for the XWayland OSK proof (#1201).

Usage: tuna-osk-probe-x11.py LOG

Runs under XWayland (GDK_BACKEND=x11) without text-input-v3, so OSK
typing arrives as wl_keyboard events forwarded through XWayland as X11
KeyPress/KeyRelease. Appends JSON lines to LOG:

  {"text": "...", "t": T}  every entry change;
  {"focus": bool, "t": T}  when the entry gains or loses focus.
"""
import json
import os
import sys
import time
from pathlib import Path

os.environ.setdefault("GDK_BACKEND", "x11")
os.environ.setdefault("GTK_IM_MODULE", "gtk-im-context-simple")

import gi  # noqa: E402

gi.require_version("Gtk", "3.0")
from gi.repository import GLib, Gtk  # noqa: E402

LOG = Path(sys.argv[1])


def log(record):
    record = dict(record, t=time.monotonic())
    with LOG.open("a", encoding="utf-8") as out:
        out.write(json.dumps(record) + "\n")


def main():
    GLib.set_prgname("tuna-osk-x11-probe")
    loop = GLib.MainLoop()
    win = Gtk.Window(title="OSK X11 Probe")
    win.set_wmclass("tuna-osk-x11-probe", "tuna-osk-x11-probe")
    win.set_default_size(480, 120)
    win.connect("destroy", lambda *_: loop.quit())

    entry = Gtk.Entry()
    entry.connect("changed", lambda e: log({"text": e.get_text()}))
    entry.connect("focus-in-event", lambda *_: log({"focus": True}) or False)
    entry.connect("focus-out-event", lambda *_: log({"focus": False}) or False)
    win.add(entry)
    win.show_all()
    entry.grab_focus()
    GLib.unix_signal_add(GLib.PRIORITY_DEFAULT, 15, lambda *_: loop.quit() or False)
    loop.run()
    return 0


if __name__ == "__main__":
    sys.exit(main())
