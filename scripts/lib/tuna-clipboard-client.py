#!/usr/bin/python3
"""A GTK window that copies and pastes on request, for the clipboard
history proof (#1556).

Usage: tuna-clipboard-client.py REQUESTS

Polls REQUESTS for {"generation": N, "copy": TEXT, "concealed": BOOL},
{"generation": N, "copy_image": true}, {"generation": N, "paste": true},
or {"generation": N, "paste_image": true} and acknowledges each new
generation in REQUESTS.ack once done. A copy offers TEXT as
text/plain;charset=utf-8 and text/plain; with "concealed" it also
offers application/x-nspasteboard-concealed-type, the concealed-content
hint a password manager sets (GTK cannot offer KDE's
x-kde-passwordManagerHint, a name without a slash). A paste writes the
clipboard's text (or "WxH" for paste_image) to REQUESTS.paste, or
"<none>" when it is empty.
"""
import json
import os
import sys
from pathlib import Path

os.environ.setdefault("ADW_DISABLE_PORTAL", "1")
os.environ.setdefault("GSK_RENDERER", "cairo")

import gi

gi.require_version("Gtk", "4.0")
gi.require_version("Gdk", "4.0")
from gi.repository import Gdk, GLib, GObject, Gtk  # noqa: E402

REQUESTS = Path(sys.argv[1])
CONCEALED = "application/x-nspasteboard-concealed-type"


def provider(text, concealed):
    data = GLib.Bytes.new(text.encode())
    parts = [
        Gdk.ContentProvider.new_for_bytes("text/plain;charset=utf-8", data),
        Gdk.ContentProvider.new_for_bytes("text/plain", data),
    ]
    if concealed:
        parts.append(Gdk.ContentProvider.new_for_bytes(CONCEALED, GLib.Bytes.new(b"secret")))
    return Gdk.ContentProvider.new_union(parts)


def main():
    GLib.set_prgname("tuna-clipboard-client")
    loop = GLib.MainLoop()
    win = Gtk.Window(title="Clipboard Client")
    win.set_default_size(480, 240)
    entry = Gtk.Entry()
    win.set_child(entry)
    last_chord = [""]

    keys = Gtk.EventControllerKey()
    keys.set_propagation_phase(Gtk.PropagationPhase.CAPTURE)

    def on_key(_ctrl, keyval, _keycode, state):
        ctrl = bool(state & Gdk.ModifierType.CONTROL_MASK)
        shift = bool(state & Gdk.ModifierType.SHIFT_MASK)
        if ctrl and keyval in (Gdk.KEY_v, Gdk.KEY_V):
            last_chord[0] = "ctrl+shift+v" if shift else "ctrl+v"
        return False

    keys.connect("key-pressed", on_key)
    entry.add_controller(keys)
    win.connect("close-request", lambda *_: loop.quit() or False)
    win.present()
    entry.grab_focus()
    clipboard = win.get_display().get_clipboard()
    handled = [-1]

    def ack(generation):
        handled[0] = generation
        Path(str(REQUESTS) + ".ack").write_text(str(generation))

    def pasted(_clipboard, result, generation):
        try:
            text = clipboard.read_text_finish(result)
        except GLib.Error:
            text = None
        Path(str(REQUESTS) + ".paste").write_text("<none>" if text is None else text)
        ack(generation)

    def pasted_image(_clipboard, result, generation):
        try:
            tex = clipboard.read_texture_finish(result)
        except GLib.Error:
            tex = None
        out = "<none>" if tex is None else f"{tex.get_width()}x{tex.get_height()}"
        Path(str(REQUESTS) + ".paste").write_text(out)
        ack(generation)

    def poll():
        try:
            data = json.loads(REQUESTS.read_text())
            generation = data["generation"]
        except (OSError, ValueError, KeyError):
            return True
        if generation == handled[0]:
            return True
        handled[0] = generation
        if "copy" in data:
            clipboard.set_content(provider(data["copy"], data.get("concealed", False)))
            ack(generation)
        elif data.get("copy_image"):
            w, h = 37, 23
            pixels = GLib.Bytes.new(bytes([0x35, 0x84, 0xE4, 0xFF]) * (w * h))
            tex = Gdk.MemoryTexture.new(w, h, Gdk.MemoryFormat.R8G8B8A8, pixels, w * 4)
            clipboard.set_content(Gdk.ContentProvider.new_for_value(GObject.Value(Gdk.Texture, tex)))
            ack(generation)
        elif data.get("paste"):
            clipboard.read_text_async(None, pasted, generation)
        elif data.get("paste_image"):
            clipboard.read_texture_async(None, pasted_image, generation)
        elif data.get("clear_entry"):
            entry.set_text("")
            ack(generation)
        elif data.get("read_entry"):
            Path(str(REQUESTS) + ".entry").write_text(entry.get_text())
            ack(generation)
        elif data.get("clear_chord"):
            last_chord[0] = ""
            ack(generation)
        elif data.get("read_chord"):
            Path(str(REQUESTS) + ".chord").write_text(last_chord[0])
            ack(generation)
        return True

    GLib.timeout_add(50, poll)
    loop.run()


main()
