#!/usr/bin/python3
"""A GTK 3 text client for the magnifier's caret-tracking proof (#1201).

Usage: tuna-caret-probe.py OUT

Maps one undecorated Gtk.Window (app id tuna-caret-probe): an area filled
green (#26a269) on its left half and orange (#e66100) on its right half,
above an entry that holds the focus. OUT always holds the latest

  {"position": N, "length": N, "caret": [x, y], "entry": [x, y, w, h],
   "area": [x, y, w, h]}

in window coordinates, `caret` being the caret's top-left as GTK draws it,
replaced atomically whenever one of them changes.

GTK 3 because its AT-SPI bridge answers GetCharacterExtents, which
gnome-shell's focusCaretTracker follows; GTK 4.14 refuses it. The
input method is GTK's built-in one, so the client has no text-input caret
rectangle and the view can only follow the AT-SPI caret events. No
decoration: AT-SPI's window coordinates then are the frame's.
"""
import json
import os
import sys

os.environ["GDK_BACKEND"] = "wayland"
os.environ["GTK_IM_MODULE"] = "gtk-im-context-simple"

import gi  # noqa: E402

gi.require_version("Gtk", "3.0")
from gi.repository import GLib, Gtk, Pango  # noqa: E402

OUT = sys.argv[1]
CSS = b"""
.probe-green { background: #26a269; }
.probe-orange { background: #e66100; }
"""

GLib.set_prgname("tuna-caret-probe")
loop = GLib.MainLoop()
window = Gtk.Window(title="Caret Probe")
window.set_decorated(False)
window.set_default_size(600, 300)
window.connect("destroy", lambda *_: loop.quit())
provider = Gtk.CssProvider()
provider.load_from_data(CSS)
Gtk.StyleContext.add_provider_for_screen(
    window.get_screen(), provider, Gtk.STYLE_PROVIDER_PRIORITY_APPLICATION
)
box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL)
area = Gtk.Box(homogeneous=True)
for css_class in ("probe-green", "probe-orange"):
    half = Gtk.Box()
    half.get_style_context().add_class(css_class)
    area.pack_start(half, True, True, 0)
box.pack_start(area, True, True, 0)
entry = Gtk.Entry()
box.pack_start(entry, False, False, 0)
window.add(box)
last = None


def rect(widget):
    x, y = widget.translate_coordinates(window, 0, 0)
    return [x, y, widget.get_allocated_width(), widget.get_allocated_height()]


def report():
    global last
    position = entry.get_position()
    index = len(entry.get_text()[:position].encode())
    strong, _weak = entry.get_layout().get_cursor_pos(index)
    layout_x, layout_y = entry.get_layout_offsets()
    x, y = entry.translate_coordinates(window, layout_x, layout_y)
    now = {
        "position": position,
        "length": entry.get_text_length(),
        "caret": [x + strong.x // Pango.SCALE, y + strong.y // Pango.SCALE],
        "entry": rect(entry),
        "area": rect(area),
    }
    if now != last and entry.get_allocated_width() > 1:
        with open(OUT + ".tmp", "w", encoding="utf-8") as stream:
            json.dump(now, stream)
        os.replace(OUT + ".tmp", OUT)
        last = now
    return True


window.show_all()
entry.grab_focus()
GLib.timeout_add(50, report)
loop.run()
