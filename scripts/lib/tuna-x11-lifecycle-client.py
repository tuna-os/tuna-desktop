#!/usr/bin/python3
"""Commanded GTK3 X11 normal window and transient dialog on the compositor's
XWayland, for the X11 pass of scripts/tuna-window-lifecycle-proof.

Both are undecorated, so no frames client changes their rectangles.
"""
import json
import os
from pathlib import Path

os.environ["GDK_BACKEND"] = "x11"

import gi  # noqa: E402

gi.require_version("Gdk", "3.0")
gi.require_version("Gtk", "3.0")
from gi.repository import Gdk, GLib, Gtk  # noqa: E402

GLib.set_prgname("tuna-x11-lifecycle")


def build(title, color, width, height, **properties):
    window = Gtk.Window(title=title, **properties)
    css = Gtk.CssProvider()
    css.load_from_data(f"window, .background {{ background: {color}; }}".encode())
    window.get_style_context().add_provider(css, Gtk.STYLE_PROVIDER_PRIORITY_APPLICATION)
    window.set_default_size(width, height)
    window.set_decorated(False)
    return window


parent = build("Tuna X11 lifecycle normal", "rgb(200,40,60)", 500, 350)
parent.show_all()
loop = GLib.MainLoop()
command = Path(os.environ["TUNA_LIFECYCLE_COMMAND"])
dialog = None
last = None


def poll():
    global dialog, last
    try:
        data = json.loads(command.read_text())
        if data["generation"] == last:
            return True
        last = data["generation"]
        if data["action"] == "dialog":
            dialog = build("Tuna X11 lifecycle dialog", "rgb(40,180,80)", 300, 180,
                           modal=True, transient_for=parent,
                           type_hint=Gdk.WindowTypeHint.DIALOG)
            dialog.show_all()
        elif data["action"] == "close-dialog":
            dialog.destroy()
            dialog = None
        elif data["action"] == "close":
            parent.destroy()
            loop.quit()
    except (OSError, ValueError, KeyError):
        pass
    return True


GLib.timeout_add(20, poll)
loop.run()
