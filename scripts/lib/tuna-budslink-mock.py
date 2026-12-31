#!/usr/bin/env python3
"""A stand-in for BlueZ and the BudsLink app, both on the session bus.

One connected, supported pair of earbuds (docs/extension-ports.md):
org.bluez' GetManagedObjects, and BudsLink's DeviceManager and Device.

Usage: tuna-budslink-mock.py

On SIGUSR1 the earbuds' battery falls, and the change is signalled as the
app signals it: the port reads again only when told to.
"""

import json
import signal

from gi.repository import Gio, GLib

MANAGER = "/io/github/maniacx/BudsLink"
DEVICE = MANAGER + "/dev_1"

XML = """<node>
  <interface name="org.freedesktop.DBus.ObjectManager">
    <method name="GetManagedObjects"><arg type="a{oa{sa{sv}}}" direction="out"/></method>
  </interface>
  <interface name="io.github.maniacx.BudsLink.DeviceManager">
    <method name="HoldService"><arg type="s" direction="in"/></method>
    <method name="ReleaseService"><arg type="s" direction="in"/></method>
    <method name="ServiceVersion"><arg type="s" direction="out"/></method>
    <method name="ListDevices"><arg type="ao" direction="out"/></method>
  </interface>
  <interface name="io.github.maniacx.BudsLink.Device">
    <property name="Alias" type="s" access="read"/>
    <property name="Config" type="s" access="read"/>
    <property name="State" type="s" access="read"/>
  </interface>
</node>"""

PROPERTIES = {
    "Alias": "Pixel Buds Pro",
    "Config": json.dumps({
        "commonIcon": "audio-headphones-symbolic",
        "battery1Icon": "left", "battery2Icon": "right",
        "toggle1Title": "Noise Control",
        "toggle1Button1Name": "Off",
        "toggle1Button2Name": "Noise Cancellation",
        "toggle1Button3Name": "Transparency",
        "optionsBox1": ["slider", "check-button"],
        "box1SliderTitle": "Ambient Level",
        "box1CheckButton": ["Conversation Awareness"],
        "showSettingsButton": True,
    }),
    "State": json.dumps({
        "computedBatteryLevel": 80,
        "battery1Level": 80, "battery1Status": "discharging",
        "battery2Level": 85, "battery2Status": "discharging",
        "toggle1Visible": True, "toggle1State": 2,
        "optionsBoxVisible": 1, "box1SliderValue": 60, "box1CheckButton1State": 1,
    }),
}


def call(conn, sender, path, iface, method, params, invocation):
    if method == "GetManagedObjects":
        uuids = ["df21fe2c-2515-4fdb-8886-f12c4d67927c"]
        reply = GLib.Variant("(a{oa{sa{sv}}})", ({"/org/bluez/hci0/dev_1": {"org.bluez.Device1": {
            "Connected": GLib.Variant("b", True), "UUIDs": GLib.Variant("as", uuids)}}},))
    elif method == "ServiceVersion":
        reply = GLib.Variant("(s)", ("0.0.1",))
    elif method == "ListDevices":
        reply = GLib.Variant("(ao)", ([DEVICE],))
    else:
        reply = None
    invocation.return_value(reply)


def get(conn, sender, path, iface, name):
    return GLib.Variant("s", PROPERTIES[name])


def main():
    bus = Gio.bus_get_sync(Gio.BusType.SESSION, None)
    node = Gio.DBusNodeInfo.new_for_xml(XML)
    manager, device = node.interfaces[1], node.interfaces[2]
    bus.register_object("/", node.interfaces[0], call, None, None)
    bus.register_object(MANAGER, manager, call, None, None)
    bus.register_object(DEVICE, device, None, get, None)
    owned = []

    def acquired(conn, name):
        owned.append(name)
        if len(owned) == 2:
            print("owns", flush=True)

    for name in ("org.bluez", "io.github.maniacx.BudsLink"):
        Gio.bus_own_name_on_connection(bus, name, Gio.BusNameOwnerFlags.NONE, acquired, None)
    def fall():
        state = json.loads(PROPERTIES["State"])
        state["computedBatteryLevel"] = 70
        PROPERTIES["State"] = json.dumps(state)
        changed = {"State": GLib.Variant("s", PROPERTIES["State"])}
        bus.emit_signal(None, DEVICE, "org.freedesktop.DBus.Properties", "PropertiesChanged",
                        GLib.Variant("(sa{sv}as)", (device.name, changed, [])))
        return GLib.SOURCE_REMOVE

    GLib.unix_signal_add(GLib.PRIORITY_DEFAULT, signal.SIGUSR1, fall)
    GLib.MainLoop().run()


if __name__ == "__main__":
    main()
