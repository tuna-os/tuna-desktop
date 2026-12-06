#!/usr/bin/python3
"""Ask the Inhibit portal's backend for an inhibition, as xdg-desktop-portal does.

Usage: tuna-inhibit-portal-client.py BACKEND APP_ID FLAGS REASON CONTROL

Calls BACKEND's org.freedesktop.impl.portal.Inhibit.Inhibit with the app id
the portal frontend would pass for that app (a Flatpak's, or a host app's
from its systemd scope) and prints "inhibited". Once the file CONTROL
exists it closes the request through org.freedesktop.impl.portal.Request,
as the frontend does when the app closes its own request handle, prints
"closed" and stays on the bus, so only the Close can release the
inhibition, not the caller leaving.
"""
import os
import sys

from gi.repository import Gio, GLib

backend, app_id, flags, reason, control = sys.argv[1:6]
bus = Gio.bus_get_sync(Gio.BusType.SESSION, None)
handle = "/org/freedesktop/portal/desktop/request/{}/tunaproof".format(
    bus.get_unique_name()[1:].replace(".", "_")
)
bus.call_sync(
    backend,
    "/org/freedesktop/portal/desktop",
    "org.freedesktop.impl.portal.Inhibit",
    "Inhibit",
    GLib.Variant(
        "(ossua{sv})",
        (handle, app_id, "", int(flags), {"reason": GLib.Variant("s", reason)}),
    ),
    None,
    Gio.DBusCallFlags.NONE,
    10000,
    None,
)
print("inhibited", handle, flush=True)
loop = GLib.MainLoop()


def poll():
    if not os.path.exists(control):
        return True
    bus.call_sync(
        backend,
        handle,
        "org.freedesktop.impl.portal.Request",
        "Close",
        None,
        None,
        Gio.DBusCallFlags.NONE,
        10000,
        None,
    )
    print("closed", flush=True)
    return False


GLib.timeout_add(100, poll)
loop.run()
