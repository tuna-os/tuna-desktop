#!/usr/bin/python3
"""Real GTK3 X11 parent and transient/modal dialog client for modal-dim proof."""
import argparse
import json
import os
from pathlib import Path

os.environ["GDK_BACKEND"] = "x11"
os.environ.pop("WAYLAND_DISPLAY", None)
os.environ.pop("WAYLAND_SOCKET", None)

import gi  # noqa: E402

gi.require_version("Gtk", "3.0")
from gi.repository import GLib, Gtk  # noqa: E402

p = argparse.ArgumentParser(description=__doc__)
p.add_argument("--command", type=Path, required=True)
args = p.parse_args()

GLib.set_prgname("tuna-modal-dim-x11")
parent_css = Gtk.CssProvider()
parent_css.load_from_data(b"window, .background { background: rgb(52, 101, 164); }")
dialog_css = Gtk.CssProvider()
dialog_css.load_from_data(b"window, .background { background: rgb(78, 154, 6); }")

loop = GLib.MainLoop()
parent = Gtk.Window(title="Tuna X11 Modal Parent")
parent.set_wmclass("tuna-modal-dim-x11", "tuna-modal-dim-x11")
parent.set_decorated(False)
parent.get_style_context().add_provider(parent_css, Gtk.STYLE_PROVIDER_PRIORITY_APPLICATION)
parent.set_default_size(480, 320)
parent.connect("destroy", lambda *_: loop.quit())
parent.show_all()

dialog = None
last_generation = None


def spawn_dialog(modal: bool):
    global dialog
    if dialog is not None:
        dialog.destroy()
    dialog = Gtk.Window(title="Tuna X11 Modal Dialog")
    dialog.set_wmclass("tuna-modal-dim-x11", "tuna-modal-dim-x11")
    dialog.set_decorated(False)
    dialog.get_style_context().add_provider(dialog_css, Gtk.STYLE_PROVIDER_PRIORITY_APPLICATION)
    dialog.set_default_size(200, 100)
    dialog.set_transient_for(parent)
    dialog.set_modal(modal)
    dialog.show_all()


def poll_command():
    global dialog, last_generation
    try:
        data = json.loads(args.command.read_text())
    except (OSError, ValueError):
        return True
    gen = data.get("generation")
    if gen == last_generation:
        return True
    last_generation = gen
    action = data.get("action", "")
    if action == "nonmodal":
        spawn_dialog(False)
    elif action == "modal-dialog":
        spawn_dialog(True)
    elif action == "set-modal" and dialog is not None:
        dialog.set_modal(True)
    elif action == "unset-modal" and dialog is not None:
        dialog.set_modal(False)
    elif action == "close-dialog" and dialog is not None:
        dialog.destroy()
        dialog = None
    elif action == "close":
        if dialog is not None:
            dialog.destroy()
            dialog = None
        parent.destroy()
        return False
    return True


GLib.timeout_add(20, poll_command)
loop.run()
