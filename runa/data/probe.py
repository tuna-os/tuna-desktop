#!/usr/bin/python3
"""An app for runa/effects that comes to the front when the shell lets it.

Usage: probe.py MARKER [SECONDS]

It opens its window after SECONDS, sends a notification that shows it again, and, as the program
that GNOME's keyboard settings are carried out by, reserves the Play key for the same. What it is
given goes to MARKER, a line each.
"""
import os
import sys
import time

os.environ.setdefault("GSK_RENDERER", "cairo")

import gi

gi.require_version("Gtk", "4.0")
from gi.repository import Gio, GLib, Gtk  # noqa: E402

MARKER, WAIT = sys.argv[1], float(sys.argv[2]) if len(sys.argv) > 2 else 0
SHELL = ("org.gnome.Shell", "/org/gnome/Shell", "org.gnome.Shell")


def note(line):
    with open(MARKER, "a", encoding="utf-8") as marker:
        marker.write(line + "\n")


class Probe(Gtk.Application):
    def do_startup(self):
        Gtk.Application.do_startup(self)
        show = Gio.SimpleAction.new("show", None)
        show.connect("activate", lambda *_: (note("shown"), self.window.present()))
        self.add_action(show)
        self.keys = self.get_dbus_connection()
        Gio.bus_own_name_on_connection(self.keys, "org.gnome.SettingsDaemon.MediaKeys",
                                       Gio.BusNameOwnerFlags.NONE, self.grab, None)

    def do_activate(self):
        time.sleep(WAIT)
        self.window = Gtk.ApplicationWindow(application=self, title="Probe")
        self.window.set_default_size(300, 200)
        self.window.present()
        notice = Gio.Notification.new("Probe is done")
        notice.set_default_action("app.show")
        self.send_notification("done", notice)

    def grab(self, *_):
        self.keys.signal_subscribe(SHELL[0], SHELL[2], "AcceleratorActivated", SHELL[1], None,
                                   Gio.DBusSignalFlags.NONE, self.pressed)
        key = GLib.Variant("(suu)", ("XF86AudioPlay", 1, 0))
        try:
            self.keys.call_sync(*SHELL, "GrabAccelerator", key, None, 0, 2000, None)
            note("grabbed")
        except GLib.Error:
            GLib.timeout_add(500, self.grab)
        return False

    def pressed(self, *signal):
        token = signal[5].unpack()[1].get("activation-token")
        note("token" if token else "no token")
        if token:
            self.window.set_startup_id(token)
        self.window.present()


sys.exit(Probe(application_id="org.tunaos.RunaProbe").run())
