#!/usr/bin/python3
"""The compositor of G-CLOUDDRIVE-SHARE-PROMPT-SERVICE (P-EX-CLOUDDRIVE). A
nested compositor does not take org.tuna.Shell.Identity, so this owns it and
answers ListShellNames with the connection that owns
org.tuna.Shell.SharePrompter, the real shell's. The proof runs it with a
root-owned copy of the interpreter named tuna-compositor, beside the cloud
drive service, which checks it as it checks an installed compositor.
"""
import sys

from gi.repository import Gio, GLib

NAME = "org.tuna.Shell.Identity"
XML = """
<node>
  <interface name="org.tuna.Shell.Identity1">
    <method name="ListShellNames"><arg type="as" direction="out"/></method>
  </interface>
</node>
"""


def bus_call(bus, member, args, reply):
    return bus.call_sync("org.freedesktop.DBus", "/org/freedesktop/DBus",
                         "org.freedesktop.DBus", member, args, GLib.VariantType(reply),
                         Gio.DBusCallFlags.NONE, 5000, None).unpack()[0]


def shell_names(bus, sender, path, interface, method, params, invocation):
    try:
        owner = bus_call(bus, "GetNameOwner",
                         GLib.Variant("(s)", ("org.tuna.Shell.SharePrompter",)), "(s)")
    except GLib.Error:
        owner = None
    invocation.return_value(GLib.Variant("(as)", ([owner] if owner else [],)))


def main():
    bus = Gio.bus_get_sync(Gio.BusType.SESSION, None)
    interface = Gio.DBusNodeInfo.new_for_xml(XML).interfaces[0]
    bus.register_object("/org/tuna/Shell/Identity", interface, shell_names, None, None)
    # DO_NOT_QUEUE: a compositor already on the bus fails the proof.
    if bus_call(bus, "RequestName", GLib.Variant("(su)", (NAME, 4)), "(u)") != 1:
        sys.exit(f"tuna-share-identity-stub: {NAME} is already owned")
    print("tuna-share-identity-stub: ready", flush=True)
    GLib.MainLoop().run()


if __name__ == "__main__":
    main()
