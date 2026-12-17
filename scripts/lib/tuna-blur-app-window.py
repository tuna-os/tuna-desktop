#!/usr/bin/python3
"""Windows for the per-app blur gates (scripts/lib/tuna-blur-apps-proof.sh).

Usage: tuna-blur-app-window.py stripes
       tuna-blur-app-window.py translucent APP_ID

stripes: a maximized, undecorated window of one-pixel black and white
columns, app id org.tuna.BlurProbe.Stripes.
translucent: an undecorated 480x320 window painted white at 15% and
nothing else, under APP_ID (Blueshell's, say), as a terminal with a
background opacity is: it asks for no blur region, so whatever the
compositor shows blurred behind it is Blur my Shell's applications blur.
"""
import sys

import gi

gi.require_version("Gdk", "4.0")
gi.require_version("Gtk", "4.0")
gi.require_version("Graphene", "1.0")
from gi.repository import Gdk, Graphene, Gtk

CSS = b"window.translucent { background-color: rgba(255, 255, 255, 0.15); }"
BLACK = Gdk.RGBA()
BLACK.parse("black")
WHITE = Gdk.RGBA()
WHITE.parse("white")


class Stripes(Gtk.Widget):
    def __init__(self):
        super().__init__(hexpand=True, vexpand=True)

    def do_snapshot(self, snapshot):
        width, height = self.get_width(), self.get_height()
        snapshot.append_color(BLACK, Graphene.Rect().init(0, 0, width, height))
        for x in range(1, width, 2):
            snapshot.append_color(WHITE, Graphene.Rect().init(x, 0, 1, height))


def activate(app, kind):
    window = Gtk.ApplicationWindow(application=app, title=f"blur app {kind}")
    window.set_decorated(False)
    if kind == "stripes":
        window.set_child(Stripes())
        window.maximize()
    else:
        provider = Gtk.CssProvider()
        provider.load_from_data(CSS)
        Gtk.StyleContext.add_provider_for_display(
            Gdk.Display.get_default(), provider, Gtk.STYLE_PROVIDER_PRIORITY_APPLICATION
        )
        window.add_css_class("translucent")
        window.set_default_size(480, 320)
        window.set_resizable(False)
    window.present()
    print("mapped", flush=True)


def main():
    kind = sys.argv[1]
    if kind == "stripes":
        app_id = "org.tuna.BlurProbe.Stripes"
    elif kind == "translucent" and len(sys.argv) == 3:
        app_id = sys.argv[2]
    else:
        sys.exit("usage: tuna-blur-app-window.py stripes | translucent APP_ID")
    app = Gtk.Application(application_id=app_id)
    app.connect("activate", activate, kind)
    app.run([])


if __name__ == "__main__":
    main()
