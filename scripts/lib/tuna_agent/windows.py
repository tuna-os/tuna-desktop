"""Opens N plain GTK 4 windows: `python3 windows.py N`. A fixture, run inside a session."""
import sys

import gi

gi.require_version("Gtk", "4.0")
from gi.repository import Gtk  # noqa: E402


def activate(app):
    for number in range(1, int(sys.argv[1]) + 1):
        window = Gtk.ApplicationWindow(application=app, title=f"Fixture window {number}",
                                       default_width=360, default_height=240)
        window.set_child(Gtk.Label(label=f"Fixture window {number}"))
        window.present()


application = Gtk.Application(application_id="org.tuna.AgentFixture")
application.connect("activate", activate)
application.run([])
