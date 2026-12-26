#!/usr/bin/python3
"""Stand in for gnome-settings-daemon's lock key in tests.

Usage: tuna-lock-keys-probe.py MARKER

Owns org.gnome.SettingsDaemon.MediaKeys, grabs Super+L from
org.gnome.Shell and calls org.gnome.ScreenSaver.Lock when it is pressed,
as gsd-media-keys does. MARKER gets "grabbed", "pressed", "locked" or
"error ...", and each of the screen saver's signals, one per line.
"""
import sys

import gi

gi.require_version("Gio", "2.0")
from gi.repository import Gio, GLib  # noqa: E402

bus = Gio.bus_get_sync(Gio.BusType.SESSION, None)
action = 0


def note(line):
    with open(sys.argv[1], "a", encoding="utf-8") as fh:
        fh.write(line + "\n")


def called(source, result):
    try:
        source.call_finish(result)
        note("locked")
    except GLib.Error as e:
        note(f"error {e.message}")


def on_key(_conn, _sender, _path, _iface, _name, params):
    if params.unpack()[0] == action:
        note("pressed")
        bus.call("org.gnome.ScreenSaver", "/org/gnome/ScreenSaver", "org.gnome.ScreenSaver",
                 "Lock", None, None, Gio.DBusCallFlags.NONE, 10000, None, called)


def on_saver(_conn, _sender, _path, _iface, name, params):
    note(" ".join([name, *map(str, params.unpack())]))


def grab():
    global action
    try:
        action = bus.call_sync("org.gnome.Shell", "/org/gnome/Shell", "org.gnome.Shell",
                               "GrabAccelerator", GLib.Variant("(suu)", ("<Super>l", 1, 0)),
                               GLib.VariantType("(u)"), Gio.DBusCallFlags.NONE, 2000,
                               None).unpack()[0]
    except GLib.Error as e:
        note(f"error {e.message}")
    if action:
        note("grabbed")
    return not action


def owned(*_):
    bus.signal_subscribe("org.gnome.Shell", "org.gnome.Shell", "AcceleratorActivated",
                         "/org/gnome/Shell", None, Gio.DBusSignalFlags.NONE, on_key)
    bus.signal_subscribe("org.gnome.ScreenSaver", "org.gnome.ScreenSaver", None,
                         "/org/gnome/ScreenSaver", None, Gio.DBusSignalFlags.NONE, on_saver)
    if grab():
        GLib.timeout_add(500, grab)


Gio.bus_own_name_on_connection(bus, "org.gnome.SettingsDaemon.MediaKeys",
                               Gio.BusNameOwnerFlags.NONE, owned, None)
GLib.MainLoop().run()
