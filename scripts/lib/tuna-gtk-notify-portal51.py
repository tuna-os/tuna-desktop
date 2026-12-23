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
  tuna-gtk-notify-portal51.py add-reply APP_ID ID TITLE RECORD
      As `add`, with priority "urgent" (the banner opens expanded and
      stays) and the button {label "Reply", action "reply",
      target <"thread-7">, purpose "im.reply-with-text"}.
  tuna-gtk-notify-portal51.py add-app APP_ID ID TITLE RECORD
      AddNotification(APP_ID, ID, {title, body, priority "high",
      default-action "app.open" <uint32 42>, buttons: [{label "Open",
      action "app.reply", target <"thread-7">}]}) and exit once recorded.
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


def add_notification(app_id, notification_id, notification, out):
    """Send AddNotification, record {"added": true} or {"error", "message"}, and return success."""
    try:
        call("AddNotification", GLib.Variant("(ssa{sv})", (app_id, notification_id, notification)))
        record(out, {"added": True})
        return True
    except GLib.Error as error:
        name = Gio.DBusError.get_remote_error(error) or error.message
        message = error.message
        prefix = f"GDBus.Error:{name}: "
        if message.startswith(prefix):
            message = message[len(prefix):]
        record(out, {"error": name, "message": message})
        return False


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
if mode == "add-app":
    app_id, notification_id, title, out = sys.argv[2:6]
    button = {
        "label": GLib.Variant("s", "Open"),
        "action": GLib.Variant("s", "app.reply"),
        "target": GLib.Variant("s", "thread-7"),
    }
    notification = {
        "title": GLib.Variant("s", title),
        "body": GLib.Variant("s", "Action targets an app with no bus name"),
        "priority": GLib.Variant("s", "high"),
        "default-action": GLib.Variant("s", "app.open"),
        "default-action-target": GLib.Variant("u", 42),
        "buttons": GLib.Variant("aa{sv}", [button]),
    }
    add_notification(app_id, notification_id, notification, out)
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
if mode == "add-reply":
    button = {
        "label": GLib.Variant("s", "Reply"),
        "action": GLib.Variant("s", "reply"),
        "target": GLib.Variant("s", "thread-7"),
        "purpose": GLib.Variant("s", "im.reply-with-text"),
    }
notification = {
    "title": GLib.Variant("s", title),
    "body": GLib.Variant("s", "Forwarded as xdg-desktop-portal-gnome 51 does"),
    "buttons": GLib.Variant("aa{sv}", [button]),
}
if mode == "add-reply":
    notification["priority"] = GLib.Variant("s", "urgent")
if not add_notification(app_id, notification_id, notification, out):
    sys.exit(0)
GLib.MainLoop().run()
