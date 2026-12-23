#!/usr/bin/python3
"""The cloud drive service for the Cloud Drives tile proof (#1978).
Emulated: nothing is synced and no storage service is contacted.

Usage: tuna-clouddrive-stub.py LOG

Owns org.tuna.CloudDrive on the session bus and serves, from
org.tuna.CloudDrive1 (docs/adr/0020-cloud-drive-service.md), the members
the shell uses: ListFolders, GetStatus, SetPaused and StatusChanged. It
starts up to date and without a folder. SetPaused changes the state and,
as the real service does, StatusChanged is sent only for a change.

Every call is appended to LOG as "TIME call METHOD ARGS pid=PID
comm=COMM" (the caller's process, from the bus).
org.tuna.Proof.Fixture.Set(STATE, FILES, FOLDERS) sets all of it the way
the service would on its own, logged as "fixture".
"""
import sys
import time

from gi.repository import Gio, GLib

LOG = sys.argv[1]
NAME = "org.tuna.CloudDrive"
PATH = "/org/tuna/CloudDrive"
CLOUD = "org.tuna.CloudDrive1"
FIXTURE = "org.tuna.Proof.Fixture"

XML = """
<node>
  <interface name="org.tuna.CloudDrive1">
    <method name="ListFolders"><arg type="a(ss)" direction="out"/></method>
    <method name="GetStatus">
      <arg type="s" direction="out"/><arg type="u" direction="out"/>
    </method>
    <method name="SetPaused"><arg type="b" direction="in"/></method>
    <signal name="StatusChanged"><arg type="s"/><arg type="u"/></signal>
  </interface>
  <interface name="org.tuna.Proof.Fixture">
    <method name="Set">
      <arg type="s" direction="in"/><arg type="u" direction="in"/>
      <arg type="a(ss)" direction="in"/>
    </method>
  </interface>
</node>
"""
NODE = Gio.DBusNodeInfo.new_for_xml(XML)

service = {"status": ("up-to-date", 0), "folders": []}
session = Gio.bus_get_sync(Gio.BusType.SESSION, None)


def log(line):
    with open(LOG, "a", encoding="utf-8") as fh:
        fh.write(f"{time.time():.3f} {line}\n")


def caller(sender):
    """'pid=PID comm=COMM' of the process behind a bus name."""
    try:
        pid = session.call_sync(
            "org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus",
            "GetConnectionUnixProcessID", GLib.Variant("(s)", (sender,)),
            GLib.VariantType("(u)"), Gio.DBusCallFlags.NONE, 2000, None).unpack()[0]
        with open(f"/proc/{pid}/comm", encoding="utf-8") as fh:
            return f"pid={pid} comm={fh.read().strip()}"
    except (GLib.Error, OSError):
        return "pid=? comm=?"


def set_status(state, files):
    if service["status"] == (state, files):
        return
    service["status"] = (state, files)
    session.emit_signal(None, PATH, CLOUD, "StatusChanged",
                        GLib.Variant("(su)", service["status"]))


def cloud_call(c, sender, path, iface, method, params, invocation):
    log(f"call {method} {params.print_(False)} {caller(sender)}")
    if method == "ListFolders":
        invocation.return_value(GLib.Variant("(a(ss))", (service["folders"],)))
    elif method == "GetStatus":
        invocation.return_value(GLib.Variant("(su)", service["status"]))
    else:
        paused = params.unpack()[0]
        files = service["status"][1]
        set_status("paused" if paused else "syncing" if files else "up-to-date", files)
        invocation.return_value(None)


def fixture_call(c, sender, path, iface, method, params, invocation):
    log(f"fixture {params.print_(False)}")
    state, files, service["folders"] = params.unpack()
    set_status(state, files)
    invocation.return_value(None)


for name, handler in ((CLOUD, cloud_call), (FIXTURE, fixture_call)):
    session.register_object(PATH, NODE.lookup_interface(name), handler, None, None)
# DO_NOT_QUEUE: a real service already on the bus fails the proof.
owned = session.call_sync("org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus",
                          "RequestName", GLib.Variant("(su)", (NAME, 4)),
                          GLib.VariantType("(u)"), Gio.DBusCallFlags.NONE, -1, None)
if owned.unpack()[0] != 1:
    sys.exit(f"tuna-clouddrive-stub: {NAME} is already owned")
print("tuna-clouddrive-stub: ready", flush=True)
GLib.MainLoop().run()
