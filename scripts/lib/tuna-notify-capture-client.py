#!/usr/bin/python3
"""The two apps behind the notification reference frames (P-NT-03, #3278).

Usage: tuna-notify-capture-client.py apps DIR
       tuna-notify-capture-client.py send mail|chat normal|critical

apps  writes the two apps' desktop entries into DIR.
send  posts that app's notification, prints its id and stays on the bus until
      killed: GNOME Shell drops an app's notifications when their sender leaves.
"""
import os
import sys

APPS = {
    "mail": ("tuna-capture-mail", "Tuna Capture Mail", "mail-unread-symbolic"),
    "chat": ("tuna-capture-chat", "Tuna Capture Chat", "user-available-symbolic"),
}
URGENCY = {"normal": 1, "critical": 2}


def write_apps(directory):
    os.makedirs(directory, exist_ok=True)
    for app_id, name, icon in APPS.values():
        with open(os.path.join(directory, app_id + ".desktop"), "w", encoding="utf-8") as entry:
            entry.write(f"[Desktop Entry]\nType=Application\nName={name}\nIcon={icon}\nExec=true\n")


def send(app, urgency):
    from gi.repository import Gio, GLib

    app_id, name, _icon = APPS[app]
    # Long enough that a collapsed banner cuts it off, and an action that
    # only an expanded one shows.
    body = (f"{app} {urgency} body: a long message that does not fit on the one line "
            "a collapsed banner gives it, so the expanded banner shows more of it")
    hints = {"desktop-entry": GLib.Variant("s", app_id), "urgency": GLib.Variant("y", URGENCY[urgency])}
    # Held until this process ends: GIO closes the shared connection with its
    # last reference, and the sender would leave the bus.
    bus = Gio.bus_get_sync(Gio.BusType.SESSION, None)
    reply = bus.call_sync(
        "org.freedesktop.Notifications", "/org/freedesktop/Notifications",
        "org.freedesktop.Notifications", "Notify",
        GLib.Variant("(susssasa{sv}i)", (name, 0, "", f"{app} {urgency} summary", body,
                                         ["reply", "Reply"], hints, -1)),
        None, Gio.DBusCallFlags.NONE, -1, None)
    print(reply.unpack()[0], flush=True)
    GLib.MainLoop().run()


if __name__ == "__main__":
    if len(sys.argv) == 3 and sys.argv[1] == "apps":
        write_apps(sys.argv[2])
    elif len(sys.argv) == 4 and sys.argv[1] == "send" and sys.argv[2] in APPS and sys.argv[3] in URGENCY:
        send(sys.argv[2], sys.argv[3])
    else:
        sys.exit(__doc__)
