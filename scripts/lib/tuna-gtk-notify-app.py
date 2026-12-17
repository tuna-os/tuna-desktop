#!/usr/bin/python3
"""A GApplication that notifies the way real apps do, for proof harnesses.

Usage: tuna-gtk-notify-app.py APP_ID RECORD TITLE

Registers APP_ID on the session bus (as every GApplication does, so the
shell can reach its org.freedesktop.Application), exports two actions,
`open` (u) and `reply` (s), and sends one notification with
g_application_send_notification:

- title TITLE, body "Sent with GNotification", high priority, a themed
  icon;
- default action `app.open` with target 42;
- a "Reply" button for `app.reply` with target "thread-7".

GLib picks the backend: inside a Flatpak sandbox (/.flatpak-info) the
Notification portal, else org.gtk.Notifications when it has an owner,
else org.freedesktop.Notifications. RECORD gets one JSON line per
activated action, {"action", "parameter", "token", "platform"}, `token` being the
activation token in the platform data (printed whole as `platform`), and a first line
{"sent": TITLE, "sandboxed": bool} once the notification is sent. The app
runs until killed.
"""
import json
import os
import sys

import gi

gi.require_version("Gio", "2.0")
from gi.repository import Gio, GLib  # noqa: E402

APP_ID, RECORD, TITLE = sys.argv[1], sys.argv[2], sys.argv[3]


def record(entry):
    with open(RECORD, "a", encoding="utf-8") as out:
        out.write(json.dumps(entry) + "\n")


class NotifyApp(Gio.Application):
    def __init__(self):
        super().__init__(application_id=APP_ID, flags=Gio.ApplicationFlags.DEFAULT_FLAGS)
        self.token = None

    def do_before_emit(self, platform_data):
        # The activation token the shell sent with the action.
        self.token = None
        self.platform = platform_data.print_(True)
        for key in ("activation-token", "desktop-startup-id"):
            value = platform_data.lookup_value(key, GLib.VariantType.new("s"))
            if value is not None and self.token is None:
                self.token = value.get_string()
        Gio.Application.do_before_emit(self, platform_data)

    def do_startup(self):
        Gio.Application.do_startup(self)
        for name, kind in (("open", "u"), ("reply", "s")):
            action = Gio.SimpleAction.new(name, GLib.VariantType.new(kind))
            action.connect("activate", self.activated)
            self.add_action(action)
        self.hold()

    def activated(self, action, parameter):
        record({
            "action": action.get_name(),
            "parameter": parameter.unpack() if parameter is not None else None,
            "token": self.token,
            "platform": getattr(self, "platform", None),
        })

    def do_activate(self):
        record({"action": "activate", "parameter": None, "token": self.token})

    def send(self):
        n = Gio.Notification.new(TITLE)
        n.set_body("Sent with GNotification")
        n.set_priority(Gio.NotificationPriority.HIGH)
        n.set_icon(Gio.ThemedIcon.new("mail-unread-symbolic"))
        n.set_default_action_and_target("app.open", GLib.Variant("u", 42))
        n.add_button_with_target("Reply", "app.reply", GLib.Variant("s", "thread-7"))
        self.send_notification("proof", n)
        record({"sent": TITLE, "sandboxed": os.path.exists("/.flatpak-info")})
        return GLib.SOURCE_REMOVE


app = NotifyApp()
app.connect("startup", lambda a: GLib.idle_add(a.send))
sys.exit(app.run([sys.argv[0]]))
