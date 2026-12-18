#!/usr/bin/python3
"""The GTK 4.24 clients of the rounded-blur parity gate.

Usage: blur-client.py stripes|frost|white

stripes: a maximized, undecorated window of one-device-pixel black and
white columns (a colour node per white column, on the surface's
fractional scale), so every pixel the compositor shows of it is pure
black or pure white.
white: a maximized, undecorated, solid white window (static blur's
high-contrast window under the dock).
frost: an undecorated 480x320 window, clear, holding a box with
`backdrop-filter: blur(24px)` and `border-radius: 32px` 16 px inside its
edges: GTK 4.24 sends that rounded box as the surface's
ext_background_effect_surface_v1 blur region (gsk/gskblurutils.c), and
draws nothing else. Run with WAYLAND_DEBUG=client to record the region.
"""
import math
import sys

import gi

gi.require_version("Gdk", "4.0")
gi.require_version("Gtk", "4.0")
gi.require_version("Graphene", "1.0")
from gi.repository import Gdk, Graphene, Gtk

FROST_CSS = b"""
window.frost { background: none; }
box.frost {
    margin: 16px;
    border-radius: 32px;
    background: none;
    backdrop-filter: blur(24px);
}
"""
BLACK = Gdk.RGBA()
BLACK.parse("black")
WHITE = Gdk.RGBA()
WHITE.parse("white")


class Stripes(Gtk.Widget):
    """One-device-pixel columns at the surface's (fractional) scale."""

    def __init__(self):
        super().__init__(hexpand=True, vexpand=True)
        self.connect("realize", self.on_realize)

    def on_realize(self, _widget):
        # A scale change re-renders the old nodes: draw them anew.
        self.get_native().get_surface().connect("notify::scale", lambda *_: self.queue_draw())

    def do_snapshot(self, snapshot):
        width, height = self.get_width(), self.get_height()
        scale = self.get_native().get_surface().get_scale()
        snapshot.append_color(BLACK, Graphene.Rect().init(0, 0, width, height))
        for x in range(1, math.ceil(width * scale), 2):
            snapshot.append_color(WHITE, Graphene.Rect().init(x / scale, 0, 1 / scale, height))


def activate(app, kind):
    window = Gtk.ApplicationWindow(application=app, title=f"blur {kind}")
    window.set_decorated(False)
    if kind == "stripes":
        window.set_child(Stripes())
        window.maximize()
    elif kind == "white":
        provider = Gtk.CssProvider()
        provider.load_from_data(b"window.white { background: white; }")
        Gtk.StyleContext.add_provider_for_display(
            Gdk.Display.get_default(), provider, Gtk.STYLE_PROVIDER_PRIORITY_APPLICATION
        )
        window.add_css_class("white")
        window.maximize()
    else:
        provider = Gtk.CssProvider()
        provider.load_from_data(FROST_CSS)
        Gtk.StyleContext.add_provider_for_display(
            Gdk.Display.get_default(), provider, Gtk.STYLE_PROVIDER_PRIORITY_APPLICATION
        )
        window.add_css_class("frost")
        window.set_default_size(480, 320)
        window.set_resizable(False)
        box = Gtk.Box(hexpand=True, vexpand=True)
        box.add_css_class("frost")
        window.set_child(box)
    window.present()
    print("mapped", flush=True)


def main():
    kind = sys.argv[1]
    if kind not in ("stripes", "frost", "white"):
        sys.exit(f"unknown client {kind!r}: stripes, frost or white")
    app = Gtk.Application(application_id=f"org.tuna.BlurProbe.{kind.capitalize()}")
    app.connect("activate", activate, kind)
    app.run([])


if __name__ == "__main__":
    main()
