#!/usr/bin/env python3
"""gsd-smartcard's tokens for scripts/tuna-lock-auth-proof (#366, P-LK-02).

Usage: tuna-smartcard-mock.py --card FILE

Owns org.gnome.SettingsDaemon.Smartcard on the session bus and serves, with
gnome-settings-daemon's shapes (plugins/smartcard/org.gnome.SettingsDaemon.
Smartcard.xml), an ObjectManager with one Token whose IsInserted is whether
FILE exists: the "card" scripts/lib/tuna-pam-smartcard.c asks a PIN for.
FILE is only looked for, never read. On readiness one line is printed:
    tuna-smartcard-mock: ready
"""
import argparse
import os
import signal

import gi

gi.require_version("Gio", "2.0")
from gi.repository import Gio, GLib  # noqa: E402

NAME = "org.gnome.SettingsDaemon.Smartcard"
PATH = "/org/gnome/SettingsDaemon/Smartcard"
TOKEN_IFACE = NAME + ".Token"
TOKEN_PATH = PATH + "/Manager/Drivers/p11_kit_proxy/Tokens/Emulated"
XML = f"""
<node>
  <interface name="org.freedesktop.DBus.ObjectManager">
    <method name="GetManagedObjects">
      <arg name="objects" direction="out" type="a{{oa{{sa{{sv}}}}}}"/>
    </method>
  </interface>
  <interface name="{TOKEN_IFACE}">
    <property name="Name" type="s" access="read"/>
    <property name="IsInserted" type="b" access="read"/>
    <property name="UsedToLogin" type="b" access="read"/>
  </interface>
</node>
"""


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--card", required=True)
    card = parser.parse_args().card
    inserted = os.path.exists(card)
    loop = GLib.MainLoop()
    bus = Gio.bus_get_sync(Gio.BusType.SESSION, None)
    interfaces = Gio.DBusNodeInfo.new_for_xml(XML).interfaces

    def props():
        return {"Name": GLib.Variant("s", "Emulated Card"),
                "IsInserted": GLib.Variant("b", inserted),
                "UsedToLogin": GLib.Variant("b", False)}

    def managed(_conn, _sender, _path, _iface, _method, _args, invocation):
        invocation.return_value(
            GLib.Variant("(a{oa{sa{sv}}})", ({TOKEN_PATH: {TOKEN_IFACE: props()}},)))

    def get(_conn, _sender, _path, _iface, name):
        return props()[name]

    def poll():
        nonlocal inserted
        now = os.path.exists(card)
        if now != inserted:
            inserted = now
            bus.emit_signal(None, TOKEN_PATH, "org.freedesktop.DBus.Properties", "PropertiesChanged",
                            GLib.Variant("(sa{sv}as)",
                                         (TOKEN_IFACE, {"IsInserted": GLib.Variant("b", now)}, [])))
        return True

    bus.register_object(PATH, interfaces[0], managed, None, None)
    bus.register_object(TOKEN_PATH, interfaces[1], None, get, None)
    GLib.timeout_add(50, poll)
    GLib.unix_signal_add(GLib.PRIORITY_DEFAULT, signal.SIGTERM, loop.quit)
    Gio.bus_own_name_on_connection(bus, NAME, Gio.BusNameOwnerFlags.NONE,
                                   lambda *_: print("tuna-smartcard-mock: ready", flush=True),
                                   lambda *_: loop.quit())
    loop.run()


if __name__ == "__main__":
    main()
