#!/usr/bin/python3
"""A GTK 4 window with one focused entry, for ibus-candidates.js.

Usage: ibus-client.py TITLE

GTK_IM_MODULE=wayland and GDK_BACKEND=wayland (set by the caller) keep the
entry on text-input-v3, the path through GNOME Shell's own input method.
"""
import sys

import gi

gi.require_version("Gtk", "4.0")
from gi.repository import GLib, Gtk  # noqa: E402

Gtk.init()
window = Gtk.Window(title=sys.argv[1], default_width=480, default_height=160)
entry = Gtk.Entry(valign=Gtk.Align.CENTER, margin_start=12, margin_end=12)
window.set_child(entry)
loop = GLib.MainLoop()
window.connect("close-request", lambda *_: loop.quit() or False)
window.present()
entry.grab_focus()
loop.run()
