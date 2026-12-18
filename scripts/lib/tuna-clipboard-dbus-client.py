#!/usr/bin/python3
"""D-Bus client helper for org.tuna.Shell.ClipboardHistory1 (#1651)."""
import json
import sys

import gi

gi.require_version("Gio", "2.0")
from gi.repository import Gio, GLib  # noqa: E402

NAME = "org.tuna.Shell.ClipboardHistory"
PATH = "/org/tuna/Shell/ClipboardHistory"
IFACE = "org.tuna.Shell.ClipboardHistory1"


def call(bus, method, params, reply_type=None):
    return bus.call_sync(
        NAME,
        PATH,
        IFACE,
        method,
        params,
        reply_type,
        Gio.DBusCallFlags.NO_AUTO_START,
        5000,
        None,
    )


def print_error(error):
    name = Gio.DBusError.get_remote_error(error) or error.message
    print(json.dumps({"error": name, "message": error.message}))


def main():
    bus = Gio.bus_get_sync(Gio.BusType.SESSION, None)
    cmd = sys.argv[1]
    try:
        if cmd == "props":
            res = bus.call_sync(
                NAME,
                PATH,
                "org.freedesktop.DBus.Properties",
                "GetAll",
                GLib.Variant("(s)", (IFACE,)),
                GLib.VariantType("(a{sv})"),
                Gio.DBusCallFlags.NO_AUTO_START,
                5000,
                None,
            )
            print(json.dumps(res.unpack()[0]))
        elif cmd == "list":
            offset, limit = int(sys.argv[2]), int(sys.argv[3])
            res = call(
                bus,
                "List",
                GLib.Variant("(uu)", (offset, limit)),
                GLib.VariantType("(a(tsxsa{sv}))"),
            )
            items = [
                {
                    "id": item[0],
                    "kind": item[1],
                    "copied_at": item[2],
                    "preview": item[3],
                    "extras": item[4],
                }
                for item in res.unpack()[0]
            ]
            print(json.dumps({"items": items}))
        elif cmd == "get":
            item_id, mime_type = int(sys.argv[2]), sys.argv[3]
            res = call(
                bus,
                "Get",
                GLib.Variant("(ts)", (item_id, mime_type)),
                GLib.VariantType("(ay)"),
            )
            raw = bytes(res.unpack()[0])
            print(json.dumps({"text": raw.decode("utf-8", errors="replace")}))
        elif cmd == "select":
            item_id = int(sys.argv[2])
            call(bus, "Select", GLib.Variant("(t)", (item_id,)))
            print(json.dumps({"ok": True}))
        elif cmd == "paste":
            item_id = int(sys.argv[2])
            shift_ids = sys.argv[3:]
            call(bus, "Paste", GLib.Variant("(tas)", (item_id, shift_ids)))
            print(json.dumps({"ok": True}))
        elif cmd == "delete":
            item_id = int(sys.argv[2])
            call(bus, "Delete", GLib.Variant("(t)", (item_id,)))
            print(json.dumps({"ok": True}))
        elif cmd == "clear":
            call(bus, "Clear", None)
            print(json.dumps({"ok": True}))
        else:
            raise ValueError(f"unknown command: {cmd}")
    except GLib.Error as error:
        print_error(error)
        sys.exit(1)


main()
