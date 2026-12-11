#!/usr/bin/python3
"""The window of the colour-filter gates (scripts/lib/tuna-color-filter-proof.sh).

Usage: tuna-color-filter-window.py

A maximized, undecorated window, app id org.tuna.ColorFilterProbe, of
three equal vertical bands in the colours scripts/lib/tuna-color-filter-check.py
expects (BANDS there): a red, a green and a blue that the filters move
apart from one another in known ways.
"""
import gi

gi.require_version("Gdk", "4.0")
gi.require_version("Gtk", "4.0")
gi.require_version("Graphene", "1.0")
from gi.repository import Gdk, Graphene, Gtk

BANDS = [(200, 40, 40), (40, 160, 60), (50, 70, 200)]


def rgba(rgb):
    color = Gdk.RGBA()
    color.red, color.green, color.blue = (v / 255 for v in rgb)
    color.alpha = 1.0
    return color


class Bands(Gtk.Widget):
    def __init__(self):
        super().__init__(hexpand=True, vexpand=True)

    def do_snapshot(self, snapshot):
        width, height = self.get_width(), self.get_height()
        step = width / len(BANDS)
        for i, rgb in enumerate(BANDS):
            snapshot.append_color(rgba(rgb), Graphene.Rect().init(i * step, 0, step + 1, height))


def activate(app):
    window = Gtk.ApplicationWindow(application=app, title="colour filter probe")
    window.set_decorated(False)
    window.set_child(Bands())
    window.maximize()
    window.present()
    print("mapped", flush=True)


def main():
    app = Gtk.Application(application_id="org.tuna.ColorFilterProbe")
    app.connect("activate", activate)
    app.run([])


if __name__ == "__main__":
    main()
