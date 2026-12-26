#!/usr/bin/python3
"""A boltd for proofs, on the bus DBUS_SYSTEM_BUS_ADDRESS names.

Usage: tuna-bolt-stub.py MARKER

Says that it looks at a device (Probing) and emits DeviceAdded for one that is connected and not
known. Each EnrollDevice appends "enrolled UID" to MARKER. SIGUSR1 ends the probing.
"""
import signal
import sys

from gi.repository import Gio, GLib

NAME, PATH = "org.freedesktop.bolt", "/org/freedesktop/bolt"
DEVICE = PATH + "/devices/proof"
XML = """<node>
 <interface name="org.freedesktop.bolt1.Manager">
  <property name="Probing" type="b" access="read"/>
  <property name="AuthMode" type="s" access="read"/>
  <method name="EnrollDevice">
   <arg type="s" direction="in"/><arg type="s" direction="in"/><arg type="s" direction="in"/>
   <arg type="o" direction="out"/>
  </method>
  <signal name="DeviceAdded"><arg type="o"/></signal>
 </interface>
 <interface name="org.freedesktop.bolt1.Device">
  <property name="Uid" type="s" access="read"/>
  <property name="Name" type="s" access="read"/>
  <property name="Status" type="s" access="read"/>
 </interface>
</node>"""
values = {
    "Probing": GLib.Variant("b", True),
    "AuthMode": GLib.Variant("s", "enabled"),
    "Uid": GLib.Variant("s", "proof"),
    "Name": GLib.Variant("s", "Proof Dock"),
    "Status": GLib.Variant("s", "connected"),
}
bus = Gio.bus_get_sync(Gio.BusType.SYSTEM, None)
node = Gio.DBusNodeInfo.new_for_xml(XML)


def call(_conn, _sender, _path, _iface, _method, params, invocation):
    with open(sys.argv[1], "a") as marker:
        marker.write(f"enrolled {params.unpack()[0]}\n")
    invocation.return_value(GLib.Variant("(o)", (DEVICE,)))


def signal_all(iface, name, args):
    bus.emit_signal(None, PATH, iface, name, args)


def probed():
    values["Probing"] = GLib.Variant("b", False)
    signal_all("org.freedesktop.DBus.Properties", "PropertiesChanged", GLib.Variant(
        "(sa{sv}as)", ("org.freedesktop.bolt1.Manager", {"Probing": values["Probing"]}, [])))
    return True


for path, iface in ((PATH, "Manager"), (DEVICE, "Device")):
    bus.register_object(path, node.lookup_interface("org.freedesktop.bolt1." + iface), call,
                        lambda *a: values[a[4]], None)
Gio.bus_own_name_on_connection(bus, NAME, Gio.BusNameOwnerFlags.NONE, None, None)
GLib.unix_signal_add(GLib.PRIORITY_DEFAULT, signal.SIGUSR1, probed)
# Once the shell knows of this name.
GLib.timeout_add_seconds(2, lambda: signal_all(
    "org.freedesktop.bolt1.Manager", "DeviceAdded", GLib.Variant("(o)", (DEVICE,))))
GLib.MainLoop().run()
