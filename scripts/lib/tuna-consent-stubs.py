#!/usr/bin/python3
"""Stand-ins for runa/consent, on the session bus of its headless session.

Usage: tuna-consent-stubs.py LOG

org.tunaos.Identity1 (WhoAmI), the compositor's org.tuna.Shell.Identity, which
a headless compositor doesn't take and which names the owner of
org.tuna.Shell.Access as the shell, and the GTK backend's Access, which
refuses and records that it was asked. Run it from a file that passes the
portal's check of the compositor.
"""
import sys

from gi.repository import Gio, GLib

SERVICES = {
    "org.tunaos.Identity1": ("/org/tunaos/Identity1", """<node>
      <interface name="org.tunaos.Identity1">
        <method name="WhoAmI"><arg type="a{sv}" direction="out"/></method>
      </interface></node>"""),
    "org.tuna.Shell.Identity": ("/org/tuna/Shell/Identity", """<node>
      <interface name="org.tuna.Shell.Identity1">
        <method name="ListShellNames"><arg type="as" direction="out"/></method>
      </interface></node>"""),
    "org.freedesktop.impl.portal.desktop.gtk": ("/org/freedesktop/portal/desktop", """<node>
      <interface name="org.freedesktop.impl.portal.Access">
        <method name="AccessDialog"><arg type="o" direction="in"/>
          <arg type="s" direction="in"/><arg type="s" direction="in"/>
          <arg type="s" direction="in"/><arg type="s" direction="in"/>
          <arg type="s" direction="in"/><arg type="a{sv}" direction="in"/>
          <arg type="u" direction="out"/><arg type="a{sv}" direction="out"/></method>
      </interface></node>"""),
}

log = open(sys.argv[1], "a", buffering=1)
bus = Gio.bus_get_sync(Gio.BusType.SESSION)


def call(_bus, _sender, _path, _interface, method, _parameters, invocation):
    print(method, file=log)
    if method == "ListShellNames":
        owner = bus.call_sync("org.freedesktop.DBus", "/org/freedesktop/DBus",
                              "org.freedesktop.DBus", "GetNameOwner",
                              GLib.Variant("(s)", ("org.tuna.Shell.Access",)), None,
                              Gio.DBusCallFlags.NONE, 5000, None).unpack()[0]
        invocation.return_value(GLib.Variant("(as)", ([owner],)))
    elif method == "WhoAmI":
        fields = {"user-id": "@ada:example.org", "homeserver-url": "https://example.org",
                  "p2panda-key": "ada-public-key"}
        invocation.return_value(GLib.Variant("(a{sv})", ({k: GLib.Variant("s", v)
                                                          for k, v in fields.items()},)))
    else:
        invocation.return_value(GLib.Variant("(ua{sv})", (1, {})))


for name, (path, xml) in SERVICES.items():
    bus.register_object(path, Gio.DBusNodeInfo.new_for_xml(xml).interfaces[0], call, None, None)
    Gio.bus_own_name_on_connection(bus, name, Gio.BusNameOwnerFlags.DO_NOT_QUEUE, None, None)
print("ready", file=log)
GLib.MainLoop().run()
