#!/usr/bin/python3
"""What xdg-desktop-portal-gnome 51's Notification backend does with
org.gtk.Notifications (src/notification.c), for proof harnesses.

Usage:
  tuna-gtk-notify-portal51.py add APP_ID ID TITLE RECORD
      AddNotification(APP_ID, ID, {title, body, buttons: [{label "Snooze",
      action "snooze", target <uint32 5>}]}) exactly as the backend
      forwards a portal notification whose button names no `app.` action,
      then listens for org.gtk.Notifications ActionInvoked and appends
      each one to RECORD as JSON {"app_id", "id", "action", "parameter",
      "platform_data"}. The first RECORD line is {"added": true} or
      {"error": NAME}. Runs until killed.
  tuna-gtk-notify-portal51.py remove APP_ID ID
      RemoveNotification(APP_ID, ID).
  tuna-gtk-notify-portal51.py owner
      Print the unique name owning org.gtk.Notifications; exit 1 with
      none (what xdg-desktop-portal-gnome reports as "proxy is for the
      well-known name org.gtk.Notifications without an owner").
"""
import json
import sys

import gi

gi.require_version("Gio", "2.0")
from gi.repository import Gio, GLib  # noqa: E402

NAME, PATH = "org.gtk.Notifications", "/org/gtk/Notifications"
bus = Gio.bus_get_sync(Gio.BusType.SESSION, None)


def call(method, params):
    return bus.call_sync(NAME, PATH, NAME, method, params, None,
                         Gio.DBusCallFlags.NO_AUTO_START, 10000, None)


def record(path, entry):
    with open(path, "a", encoding="utf-8") as out:
        out.write(json.dumps(entry) + "\n")


mode = sys.argv[1]
if mode == "owner":
    try:
        owner = bus.call_sync("org.freedesktop.DBus", "/org/freedesktop/DBus",
                              "org.freedesktop.DBus", "GetNameOwner",
                              GLib.Variant("(s)", (NAME,)), None, 0, 5000, None)
    except GLib.Error as error:
        print(Gio.DBusError.get_remote_error(error) or error.message)
        sys.exit(1)
    print(owner.unpack()[0])
    sys.exit(0)
if mode == "remove":
    call("RemoveNotification", GLib.Variant("(ss)", (sys.argv[2], sys.argv[3])))
    sys.exit(0)

app_id, notification_id, title, out = sys.argv[2:6]


def on_signal(_conn, _sender, _path, _iface, _member, params):
    a, n, action, parameter, platform = params.unpack()
    record(out, {"app_id": a, "id": n, "action": action,
                 "parameter": parameter, "platform_data": platform})


bus.signal_subscribe(None, NAME, "ActionInvoked", PATH, None,
                     Gio.DBusSignalFlags.NONE, on_signal)
button = {
    "label": GLib.Variant("s", "Snooze"),
    "action": GLib.Variant("s", "snooze"),
    "target": GLib.Variant("u", 5),
}
notification = {
    "title": GLib.Variant("s", title),
    "body": GLib.Variant("s", "Forwarded as xdg-desktop-portal-gnome 51 does"),
    "buttons": GLib.Variant("aa{sv}", [button]),
}
try:
    call("AddNotification", GLib.Variant("(ssa{sv})", (app_id, notification_id, notification)))
    record(out, {"added": True})
except GLib.Error as error:
    name = Gio.DBusError.get_remote_error(error) or error.message
    message = error.message
    prefix = f"GDBus.Error:{name}: "
    if message.startswith(prefix):
        message = message[len(prefix):]
    record(out, {"error": name, "message": message})
    sys.exit(0)
GLib.MainLoop().run()
