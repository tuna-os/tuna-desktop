#!/usr/bin/python3
"""A solid-colour GTK3 window and its modal dialog on the compositor's XWayland.

SIGUSR1 opens the dialog modal (`_NET_WM_STATE_MODAL` before its map) or,
once it is open, makes it modal again; SIGUSR2 makes it non-modal. GTK sends
both later changes as `_NET_WM_STATE` client messages.
"""
import os
import signal

os.environ["GDK_BACKEND"] = "x11"

import gi  # noqa: E402

gi.require_version("Gdk", "3.0")
gi.require_version("Gtk", "3.0")
from gi.repository import Gdk, GLib, Gtk  # noqa: E402

GLib.set_prgname("tuna-x11-modal")
css = Gtk.CssProvider()
css.load_from_data(b"window, .background { background: rgb(200,160,120); }")


def build(title, width, height, **properties):
    window = Gtk.Window(title=title, **properties)
    window.get_style_context().add_provider(css, Gtk.STYLE_PROVIDER_PRIORITY_APPLICATION)
    window.set_default_size(width, height)
    return window


loop = GLib.MainLoop()
parent = build("Tuna X11 parent", 500, 400)
parent.connect("destroy", lambda *_: loop.quit())
parent.show_all()
# The type a GtkDialog has: Mutter attaches no modal window of type normal.
dialog = build("Tuna X11 dialog", 160, 80, modal=True, transient_for=parent,
               type_hint=Gdk.WindowTypeHint.DIALOG)


def set_modal(modal):
    dialog.set_modal(modal)
    dialog.show_all()
    return GLib.SOURCE_CONTINUE


GLib.unix_signal_add(GLib.PRIORITY_DEFAULT, signal.SIGUSR1, set_modal, True)
GLib.unix_signal_add(GLib.PRIORITY_DEFAULT, signal.SIGUSR2, set_modal, False)
loop.run()
