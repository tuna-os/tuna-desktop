#!/usr/bin/python3
"""GNOME Software's action group for app-menu proofs (#1182).

Usage: tuna-software-stub.py MARKER [STATE_FILE]

Serves org.gtk.Actions as org.gnome.Software at /org/gnome/Software on
the session bus. Each Activate call appends "<action> <parameters>" to
MARKER, so the proof can read what App Details asked for.

With STATE_FILE it has offline updates too, for end-session dialogs
(org.gnome.Software.OfflineUpdates): GetState answers what is in the
file, and SetAction and Cancel are appended to MARKER.
"""
import sys

from gi.repository import Gio, GLib

MARKER = sys.argv[1]
STATE_FILE = sys.argv[2] if len(sys.argv) > 2 else None
XML = """
<node><interface name="org.gtk.Actions">
  <method name="Activate">
    <arg type="s" direction="in"/><arg type="av" direction="in"/>
    <arg type="a{sv}" direction="in"/></method>
</interface>
<interface name="org.gnome.Software.OfflineUpdates">
  <method name="GetState"><arg type="s" direction="out"/></method>
  <method name="SetAction"><arg type="s" direction="in"/></method>
  <method name="Cancel"/>
</interface></node>
"""


def method_call(conn, sender, path, iface, method, params, invocation):
    if method == "Activate":
        action, args, _platform = params.unpack()
        with open(MARKER, "a") as fh:
            fh.write(f"{action} {args}\n")
        invocation.return_value(None)


def updates_call(conn, sender, path, iface, method, params, invocation):
    if method == "GetState":
        with open(STATE_FILE) as fh:
            invocation.return_value(GLib.Variant("(s)", (fh.read().strip(),)))
        return
    with open(MARKER, "a") as fh:
        fh.write(" ".join([method, *params.unpack()]) + "\n")
    invocation.return_value(None)


def on_bus(conn, name):
    actions, updates = Gio.DBusNodeInfo.new_for_xml(XML).interfaces
    conn.register_object("/org/gnome/Software", actions, method_call, None, None)
    if STATE_FILE:
        conn.register_object("/org/gnome/Software/OfflineUpdates", updates, updates_call,
                             None, None)


def on_name(conn, name):
    print("tuna-software-stub: ready", flush=True)


Gio.bus_own_name(Gio.BusType.SESSION, "org.gnome.Software",
                 Gio.BusNameOwnerFlags.NONE, on_bus, on_name, None)
GLib.MainLoop().run()
