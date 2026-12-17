#!/usr/bin/python3
"""gsd-rfkill and gsd-power's keyboard backlight for the airplane and
keyboard-backlight proof (P-PN-05, #1038). Emulated: no radio and no
keyboard backlight is touched.

Usage: tuna-gsd-rfkill-kbd-stub.py LOG

Serves, on the session bus, what GNOME 51's quick settings read:

- org.gnome.SettingsDaemon.Rfkill (gnome-settings-daemon's rfkill
  plugin): AirplaneMode (rw), HardwareAirplaneMode, HasAirplaneMode and
  ShouldShowAirplaneMode, and the Bluetooth equivalents. The radios are
  present and shown; airplane mode starts off.
- org.gnome.SettingsDaemon.Power, interface
  org.gnome.SettingsDaemon.Power.Keyboard (gsd-power's keyboard
  backlight): Brightness (rw, percent) and Steps. As gsd-power does, it
  fronts UPower's org.freedesktop.UPower.KbdBacklight on the system bus
  (the proof's private one, where tuna-service-stubs.py serves it):
  Steps is GetMaxBrightness + 1, Brightness is the level as a whole
  percentage of the maximum, a write is SetBrightness of the nearest
  level, and UPower's BrightnessChanged is passed on.

Every property write is appended to LOG as
"TIME set INTERFACE PROPERTY VALUE pid=PID comm=COMM" (the writer's
process, from the bus), then answered with PropertiesChanged as the real
daemons do. org.tuna.Proof.Fixture.Set(INTERFACE, PROPERTY, VALUE) on
either object changes a property the way the daemon would on its own
(a hardware switch, a removed radio), logged as "fixture".
"""
import os
import sys
import time

from gi.repository import Gio, GLib

LOG = sys.argv[1]
RFKILL_NAME = "org.gnome.SettingsDaemon.Rfkill"
RFKILL_PATH = "/org/gnome/SettingsDaemon/Rfkill"
RFKILL = "org.gnome.SettingsDaemon.Rfkill"
POWER_NAME = "org.gnome.SettingsDaemon.Power"
POWER_PATH = "/org/gnome/SettingsDaemon/Power"
KEYBOARD = "org.gnome.SettingsDaemon.Power.Keyboard"
UPOWER = "org.freedesktop.UPower"
KBD_PATH = "/org/freedesktop/UPower/KbdBacklight"
KBD = "org.freedesktop.UPower.KbdBacklight"
FIXTURE = "org.tuna.Proof.Fixture"
PROPS = "org.freedesktop.DBus.Properties"

XML = """
<node>
  <interface name="org.gnome.SettingsDaemon.Rfkill">
    <property name="AirplaneMode" type="b" access="readwrite"/>
    <property name="HardwareAirplaneMode" type="b" access="read"/>
    <property name="HasAirplaneMode" type="b" access="read"/>
    <property name="ShouldShowAirplaneMode" type="b" access="read"/>
    <property name="BluetoothAirplaneMode" type="b" access="readwrite"/>
    <property name="BluetoothHardwareAirplaneMode" type="b" access="read"/>
    <property name="BluetoothHasAirplaneMode" type="b" access="read"/>
  </interface>
  <interface name="org.gnome.SettingsDaemon.Power.Keyboard">
    <property name="Brightness" type="i" access="readwrite"/>
    <property name="Steps" type="i" access="read"/>
  </interface>
  <interface name="org.tuna.Proof.Fixture">
    <method name="Set">
      <arg type="s" direction="in"/><arg type="s" direction="in"/>
      <arg type="v" direction="in"/>
    </method>
  </interface>
</node>
"""
NODE = Gio.DBusNodeInfo.new_for_xml(XML)

rfkill = {
    "AirplaneMode": GLib.Variant("b", False),
    "HardwareAirplaneMode": GLib.Variant("b", False),
    "HasAirplaneMode": GLib.Variant("b", True),
    "ShouldShowAirplaneMode": GLib.Variant("b", True),
    "BluetoothAirplaneMode": GLib.Variant("b", False),
    "BluetoothHardwareAirplaneMode": GLib.Variant("b", False),
    "BluetoothHasAirplaneMode": GLib.Variant("b", True),
}
# UPower's level and maximum, read at start and followed after.
kbd = {"now": 0, "max": 0}
session = Gio.bus_get_sync(Gio.BusType.SESSION, None)
system = Gio.bus_get_sync(Gio.BusType.SYSTEM, None)


def log(line):
    with open(LOG, "a", encoding="utf-8") as fh:
        fh.write(f"{time.time():.3f} {line}\n")


def writer(sender):
    """'pid=PID comm=COMM' of the process behind a bus name."""
    try:
        pid = session.call_sync(
            "org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus",
            "GetConnectionUnixProcessID", GLib.Variant("(s)", (sender,)),
            GLib.VariantType("(u)"), Gio.DBusCallFlags.NONE, 2000, None).unpack()[0]
        with open(f"/proc/{pid}/comm", encoding="utf-8") as fh:
            return f"pid={pid} comm={fh.read().strip()}"
    except (GLib.Error, OSError):
        return "pid=? comm=?"


def upower(method, args=None, reply=None):
    return system.call_sync(UPOWER, KBD_PATH, KBD, method, args,
                            GLib.VariantType(reply) if reply else None,
                            Gio.DBusCallFlags.NONE, 2000, None)


def percent():
    """gsd_power_backlight_abs_to_percentage(0, max, now)."""
    if kbd["max"] < 1:
        return -1
    return kbd["now"] * 100 // kbd["max"]


def changed(path, iface, props):
    session.emit_signal(None, path, PROPS, "PropertiesChanged",
                        GLib.Variant("(sa{sv}as)", (iface, props, [])))


def get_property(c, sender, path, iface, prop):
    if iface == RFKILL:
        return rfkill[prop]
    if prop == "Brightness":
        return GLib.Variant("i", percent())
    if prop == "Steps":
        return GLib.Variant("i", kbd["max"] + 1)
    return None


def set_property(c, sender, path, iface, prop, value):
    log(f"set {iface} {prop} {value.print_(False)} {writer(sender)}")
    if iface == RFKILL:
        rfkill[prop] = value
        changed(path, iface, {prop: value})
        return True
    # gsd-power: the nearest UPower level, then the percentage it reads as.
    level = int(kbd["max"] * min(max(value.unpack(), 0), 100) / 100 + 0.5)
    upower("SetBrightness", GLib.Variant("(i)", (level,)))
    kbd["now"] = level
    changed(path, iface, {"Brightness": GLib.Variant("i", percent())})
    return True


def method_call(c, sender, path, iface, method, params, invocation):
    target, prop, value = params.unpack()
    variant = params.get_child_value(2).get_variant()
    log(f"fixture {target} {prop} {variant.print_(False)}")
    if target == RFKILL:
        rfkill[prop] = variant
        changed(RFKILL_PATH, RFKILL, {prop: variant})
    else:
        upower("SetBrightness", GLib.Variant("(i)", (int(value),)))
        kbd["now"] = int(value)
        changed(POWER_PATH, KEYBOARD, {"Brightness": GLib.Variant("i", percent())})
    invocation.return_value(None)


def upower_changed(c, sender, path, iface, signal, params):
    kbd["now"] = params.unpack()[0]
    changed(POWER_PATH, KEYBOARD, {"Brightness": GLib.Variant("i", percent())})


kbd["max"] = upower("GetMaxBrightness", None, "(i)").unpack()[0]
kbd["now"] = upower("GetBrightness", None, "(i)").unpack()[0]
system.signal_subscribe(UPOWER, KBD, "BrightnessChanged", KBD_PATH, None,
                        Gio.DBusSignalFlags.NONE, upower_changed)
for path, iface in ((RFKILL_PATH, RFKILL), (POWER_PATH, KEYBOARD),
                    (RFKILL_PATH, FIXTURE), (POWER_PATH, FIXTURE)):
    session.register_object(path, NODE.lookup_interface(iface),
                            method_call if iface == FIXTURE else None,
                            get_property, set_property)
for name in (RFKILL_NAME, POWER_NAME):
    # DO_NOT_QUEUE: a real daemon already on the bus fails the proof.
    owned = session.call_sync("org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus",
                              "RequestName", GLib.Variant("(su)", (name, 4)),
                              GLib.VariantType("(u)"), Gio.DBusCallFlags.NONE, -1, None)
    if owned.unpack()[0] != 1:
        sys.exit(f"tuna-gsd-rfkill-kbd-stub: {name} is already owned")
print("tuna-gsd-rfkill-kbd-stub: ready", flush=True)
GLib.MainLoop().run()
