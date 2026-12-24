#!/usr/bin/python3
"""An X11 window with resize increments for the shell blur capture
(run-shell.sh), as a terminal's: gnome-shell shows its size in them while it
is resized.

A GTK 3 toplevel (run with GDK_BACKEND=x11 on the session's XWayland; GTK 4
has no resize increments): undecorated, 800x400, in increments of 10x20 over
a base size of 0, so 80 columns by 20 rows. It draws one-pixel black and
white columns, which show whether what is over them blurs them.
"""
import gi

gi.require_version("Gdk", "3.0")
gi.require_version("Gtk", "3.0")
from gi.repository import Gdk, Gtk  # noqa: E402


def draw(area, context):
    width, height = area.get_allocated_width(), area.get_allocated_height()
    context.set_source_rgb(0, 0, 0)
    context.paint()
    context.set_source_rgb(1, 1, 1)
    for x in range(1, width, 2):
        context.rectangle(x, 0, 1, height)
    context.fill()


def main():
    window = Gtk.Window(title="blur grid")
    window.set_decorated(False)
    window.set_default_size(800, 400)
    geometry = Gdk.Geometry()
    geometry.base_width = geometry.base_height = 0
    geometry.width_inc, geometry.height_inc = 10, 20
    window.set_geometry_hints(None, geometry, Gdk.WindowHints.BASE_SIZE | Gdk.WindowHints.RESIZE_INC)
    area = Gtk.DrawingArea()
    area.connect("draw", draw)
    window.add(area)
    window.connect("destroy", Gtk.main_quit)
    window.show_all()
    print("mapped", flush=True)
    Gtk.main()


if __name__ == "__main__":
    main()
