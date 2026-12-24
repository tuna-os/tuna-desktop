#!/usr/bin/python3
"""A GTK window with one focused text field, for the IME proof.

Usage: tuna-ime-window.py OUT [PASSWORD_OUT]

Writes the field's text to OUT whenever it changes. With PASSWORD_OUT,
SIGUSR1 adds a password field, "IME Password Field"; whether it holds the
dummy text the proof types ("match" or "differs"), never the text itself,
goes to PASSWORD_OUT. GTK talks to the
compositor's text-input-v3 (GTK_IM_MODULE=wayland), as in a GNOME
session.
"""
import os
import signal
import sys

os.environ.setdefault("GSK_RENDERER", "cairo")
os.environ.setdefault("GTK_IM_MODULE", "wayland")

import gi  # noqa: E402

gi.require_version("Gtk", "4.0")
from gi.repository import GLib, Gtk  # noqa: E402

OUT = sys.argv[1]
PASSWORD_OUT = sys.argv[2] if len(sys.argv) > 2 else None
# What the test engine would compose into 你好.
PASSWORD_DUMMY = "nihao "


def write(path, text):
    with open(path + ".tmp", "w", encoding="utf-8") as fh:
        fh.write(text)
    os.replace(path + ".tmp", path)


def changed(entry):
    write(OUT, entry.get_text())


def password_changed(entry):
    write(PASSWORD_OUT, "match" if entry.get_text() == PASSWORD_DUMMY else "differs")


def add_password_field():
    password = Gtk.PasswordEntry()
    password.update_property([Gtk.AccessibleProperty.LABEL], ["IME Password Field"])
    password.connect("changed", password_changed)
    box.append(password)
    return GLib.SOURCE_REMOVE


GLib.set_prgname("tuna-ime")
loop = GLib.MainLoop()
win = Gtk.Window(title="IME")
win.set_default_size(480, 160)
win.connect("close-request", lambda *_: loop.quit() or False)
entry = Gtk.Entry()
entry.update_property([Gtk.AccessibleProperty.LABEL], ["IME Field"])
entry.connect("changed", changed)
box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=8)
box.append(entry)
menu = Gtk.MenuButton(label="IME Popover")
popover = Gtk.Popover()
popup_entry = Gtk.Entry()
popup_entry.update_property([Gtk.AccessibleProperty.LABEL], ["IME Popover Field"])
popover.set_child(popup_entry)
popover.connect("show", lambda *_: popup_entry.grab_focus())
# No grab on "closed": grabbing while the popover hides races the
# compositor's focus restore and leaves in-client focus anywhere but the
# entry (#566). The proof clicks the entry itself when it needs focus.
menu.set_popover(popover)
box.append(menu)
win.set_child(box)
if PASSWORD_OUT:
    GLib.unix_signal_add(GLib.PRIORITY_DEFAULT, signal.SIGUSR1, add_password_field)
win.present()
entry.grab_focus()
loop.run()
