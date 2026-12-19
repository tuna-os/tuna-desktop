#!/usr/bin/env python3
"""Take a screenshot through the XDG Screenshot portal and print its path.

The desktop asks the user for consent (Allow/Deny). Exit status: 0 with the
file path on stdout, 1 when the user denied or cancelled, 2 on error.
"""
import secrets
import sys
from urllib.parse import unquote, urlparse

import gi

gi.require_version("Gio", "2.0")
from gi.repository import Gio, GLib  # noqa: E402

PORTAL = "org.freedesktop.portal.Desktop"
PATH = "/org/freedesktop/portal/desktop"


def main():
    bus = Gio.bus_get_sync(Gio.BusType.SESSION, None)
    token = "tuna_skill_" + secrets.token_hex(8)
    sender = bus.get_unique_name()[1:].replace(".", "_")
    request = f"/org/freedesktop/portal/desktop/request/{sender}/{token}"
    loop = GLib.MainLoop()
    outcome = {"code": 2, "uri": None}

    def on_response(_conn, _sender, _path, _iface, _signal, params):
        code, results = params.unpack()
        outcome["code"] = code
        outcome["uri"] = results.get("uri")
        loop.quit()

    # Subscribe before calling so a fast reply is not missed.
    bus.signal_subscribe(None, "org.freedesktop.portal.Request", "Response", request,
                         None, Gio.DBusSignalFlags.NONE, on_response)
    options = {"handle_token": GLib.Variant("s", token),
               "interactive": GLib.Variant("b", False)}
    bus.call_sync(PORTAL, PATH, "org.freedesktop.portal.Screenshot", "Screenshot",
                  GLib.Variant("(sa{sv})", ("", options)), None,
                  Gio.DBusCallFlags.NONE, -1, None)
    GLib.timeout_add_seconds(180, loop.quit)
    loop.run()
    uri = outcome["uri"]
    if outcome["code"] != 0 or not uri:
        print("screenshot denied or cancelled", file=sys.stderr)
        return 1
    print(unquote(urlparse(uri).path))
    return 0


if __name__ == "__main__":
    try:
        sys.exit(main())
    except GLib.Error as e:
        print(f"portal error: {e.message}", file=sys.stderr)
        sys.exit(2)
