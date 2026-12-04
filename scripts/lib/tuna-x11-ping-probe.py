#!/usr/bin/env python3
"""X11 window for tuna-gtk-shell-proof's G-X11-PING (#1035).

A GTK 3 toplevel on X11 (run with GDK_BACKEND=x11): GDK lists
_NET_WM_PING in WM_PROTOCOLS and answers each ping from its main loop,
so the window is responsive while the process runs and hung while the
proof holds it with SIGSTOP. Prints "ready" once mapped.
"""

import sys

import gi

gi.require_version("Gtk", "3.0")
from gi.repository import GLib, Gtk  # noqa: E402

TITLE = "Tuna Ping Probe"


def main():
    window = Gtk.Window(title=TITLE)
    window.set_default_size(480, 320)
    window.connect("destroy", Gtk.main_quit)

    def mapped(*_):
        print("ready", flush=True)

    window.connect("map-event", mapped)
    window.show_all()
    GLib.unix_signal_add(GLib.PRIORITY_DEFAULT, 15, Gtk.main_quit)
    Gtk.main()
    return 0


if __name__ == "__main__":
    sys.exit(main())
