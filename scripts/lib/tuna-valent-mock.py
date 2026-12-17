#!/usr/bin/env python3
"""A stand-in for Valent on the session bus.

Serves the same public surface Valent's own GNOME Shell extension and
Tuna's Valent tile use (docs/extension-ports.md, "Valent"):

- org.freedesktop.Application at APP_ID's object path (org.tunaos.valent
  at /org/tunaos/valent, Tuna's build, unless APP_ID names another, such
  as upstream's ca.andyholmes.Valent): Activate, and
  ActivateAction for quit, window(s), share-dialog and messages-window;
- org.freedesktop.DBus.ObjectManager there: two paired devices, "Pixel 8"
  connected with its battery at 64% and charging, "Galaxy Tab"
  disconnected;
- org.gtk.Actions on each connected device: battery.state (a{sv}),
  findmyphone.ring, share.uris, clipboard.push, sms.sync, sftp.browse
  and ping.ping.

Every activation is appended to LOG as "app NAME [PARAM]" or
"device ID ACTION". `quit` releases the name and exits, as Valent does.

Usage: tuna-valent-mock.py LOG [APP_ID]
"""

import sys

from gi.repository import Gio, GLib

NAME = sys.argv[2] if len(sys.argv) > 2 else "org.tunaos.valent"
PATH = "/" + NAME.replace(".", "/")
DEVICE_IFACE = "ca.andyholmes.Valent.Device"

XML = """<node>
  <interface name="org.freedesktop.Application">
    <method name="Activate"><arg type="a{sv}" direction="in"/></method>
    <method name="Open"><arg type="as" direction="in"/><arg type="s" direction="in"/><arg type="a{sv}" direction="in"/></method>
    <method name="ActivateAction"><arg type="s" direction="in"/><arg type="av" direction="in"/><arg type="a{sv}" direction="in"/></method>
  </interface>
  <interface name="org.freedesktop.DBus.ObjectManager">
    <method name="GetManagedObjects"><arg type="a{oa{sa{sv}}}" direction="out"/></method>
    <signal name="InterfacesAdded"><arg type="o"/><arg type="a{sa{sv}}"/></signal>
    <signal name="InterfacesRemoved"><arg type="o"/><arg type="as"/></signal>
  </interface>
  <interface name="org.gtk.Actions">
    <method name="List"><arg type="as" direction="out"/></method>
    <method name="Describe"><arg type="s" direction="in"/><arg type="(bgav)" direction="out"/></method>
    <method name="DescribeAll"><arg type="a{s(bgav)}" direction="out"/></method>
    <method name="Activate"><arg type="s" direction="in"/><arg type="av" direction="in"/><arg type="a{sv}" direction="in"/></method>
    <method name="SetState"><arg type="s" direction="in"/><arg type="v" direction="in"/><arg type="a{sv}" direction="in"/></method>
    <signal name="Changed"><arg type="as"/><arg type="a{sb}"/><arg type="a{sv}"/><arg type="a{s(bgav)}"/></signal>
  </interface>
</node>"""

DEVICES = {
    "phone": {"Name": "Pixel 8", "IconName": "phone-symbolic", "State": 3},
    "tablet": {"Name": "Galaxy Tab", "IconName": "tablet-symbolic", "State": 2},
}
ACTIONS = ["findmyphone.ring", "share.uris", "clipboard.push", "sms.sync", "sftp.browse", "ping.ping"]


def battery():
    return GLib.Variant("a{sv}", {
        "charging": GLib.Variant("b", True),
        "percentage": GLib.Variant("d", 64.0),
        "icon-name": GLib.Variant("s", "battery-good-charging-symbolic"),
        "is-present": GLib.Variant("b", True),
        "time-to-empty": GLib.Variant("x", 0),
        "time-to-full": GLib.Variant("x", 1800),
    })


def describe_all(device_id):
    if DEVICES[device_id]["State"] & 1 == 0:
        return {}
    out = {"battery.state": (True, "", [battery()])}
    for name in ACTIONS:
        out[name] = (True, "as" if name == "share.uris" else "", [])
    return out


def main():
    log_path = sys.argv[1]
    loop = GLib.MainLoop()
    node = Gio.DBusNodeInfo.new_for_xml(XML)

    def record(line):
        with open(log_path, "a", encoding="utf-8") as log:
            log.write(line + "\n")

    def app_call(conn, sender, path, iface, method, params, invocation):
        if iface == "org.freedesktop.Application" and method == "ActivateAction":
            action, args, _ = params.unpack()
            arg = f" {args[0]}" if args else ""
            record(f"app {action}{arg}")
            invocation.return_value(None)
            if action == "quit":
                GLib.idle_add(loop.quit)
            return
        if iface == "org.freedesktop.Application":
            record(f"app {method}")
            invocation.return_value(None)
            return
        if iface == "org.freedesktop.DBus.ObjectManager":
            objects = {
                f"{PATH}/Device/{dev}": {
                    DEVICE_IFACE: {
                        "Id": GLib.Variant("s", dev),
                        "Name": GLib.Variant("s", props["Name"]),
                        "IconName": GLib.Variant("s", props["IconName"]),
                        "State": GLib.Variant("u", props["State"]),
                    },
                }
                for dev, props in DEVICES.items()
            }
            invocation.return_value(GLib.Variant("(a{oa{sa{sv}}})", (objects,)))
            return
        invocation.return_dbus_error("org.freedesktop.DBus.Error.UnknownMethod", method)

    def device_call(device_id):
        def call(conn, sender, path, iface, method, params, invocation):
            actions = describe_all(device_id)
            if method == "DescribeAll":
                invocation.return_value(GLib.Variant("(a{s(bgav)})", (actions,)))
            elif method == "List":
                invocation.return_value(GLib.Variant("(as)", (list(actions),)))
            elif method == "Describe":
                name = params.unpack()[0]
                if name not in actions:
                    invocation.return_dbus_error("org.freedesktop.DBus.Error.InvalidArgs", name)
                else:
                    invocation.return_value(GLib.Variant("((bgav))", (actions[name],)))
            elif method == "Activate":
                name = params.unpack()[0]
                record(f"device {device_id} {name}")
                invocation.return_value(None)
            else:
                invocation.return_value(None)
        return call

    def on_bus(conn, _name):
        app = node.lookup_interface("org.freedesktop.Application")
        manager = node.lookup_interface("org.freedesktop.DBus.ObjectManager")
        actions = node.lookup_interface("org.gtk.Actions")
        conn.register_object(PATH, app, app_call, None, None)
        conn.register_object(PATH, manager, app_call, None, None)
        for dev in DEVICES:
            conn.register_object(f"{PATH}/Device/{dev}", actions, device_call(dev), None, None)

    def on_name(_conn, _name):
        print("tuna-valent-mock: owns " + NAME, flush=True)

    def on_lost(_conn, _name):
        loop.quit()

    owner = Gio.bus_own_name(Gio.BusType.SESSION, NAME, Gio.BusNameOwnerFlags.NONE, on_bus, on_name, on_lost)
    loop.run()
    Gio.bus_unown_name(owner)


if __name__ == "__main__":
    main()
