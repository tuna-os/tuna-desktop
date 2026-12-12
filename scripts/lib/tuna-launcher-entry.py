#!/usr/bin/python3
"""An app on the session bus with a Unity launcher entry, for proofs.

Usage: tuna-launcher-entry.py APP_URI COUNT PROGRESS

Exports com.canonical.Unity.LauncherEntry at /org/tuna/LauncherEntryProof,
whose Query answers with APP_URI and the entry, emits one Update with
count COUNT and progress PROGRESS (both visible), as libunity and
Electron do, and stays on the bus until killed: leaving it takes the
entry off the app's icon.
"""

import sys

from gi.repository import Gio, GLib

IFACE = "com.canonical.Unity.LauncherEntry"
PATH = "/org/tuna/LauncherEntryProof"
XML = f"""<node><interface name="{IFACE}">
  <method name="Query"><arg type="s" direction="out"/><arg type="a{{sv}}" direction="out"/></method>
  <signal name="Update"><arg type="s"/><arg type="a{{sv}}"/></signal>
</interface></node>"""


def main():
    uri, count, progress = sys.argv[1], int(sys.argv[2]), float(sys.argv[3])
    props = {
        "count": GLib.Variant("x", count),
        "count-visible": GLib.Variant("b", True),
        "progress": GLib.Variant("d", progress),
        "progress-visible": GLib.Variant("b", True),
    }
    bus = Gio.bus_get_sync(Gio.BusType.SESSION)
    info = Gio.DBusNodeInfo.new_for_xml(XML).lookup_interface(IFACE)

    def call(_conn, _sender, _path, _iface, method, _params, invocation):
        if method == "Query":
            invocation.return_value(GLib.Variant("(sa{sv})", (uri, props)))

    bus.register_object(PATH, info, call)
    bus.emit_signal(None, PATH, IFACE, "Update", GLib.Variant("(sa{sv})", (uri, props)))
    bus.flush_sync()
    print("emitted", flush=True)
    GLib.MainLoop().run()


if __name__ == "__main__":
    main()
