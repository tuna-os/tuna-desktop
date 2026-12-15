#!/usr/bin/env python3
"""A controllable gsd-smartcard ObjectManager for scripts/tuna-lock-auth-proof (#366, P-LK-02).

Usage: tuna-smartcard-mock.py --address BUS --log FILE.jsonl [--inserted]

Owns org.gnome.SettingsDaemon.Smartcard on the private session bus at BUS
(never the host's session bus) and serves gnome-settings-daemon's smartcard
D-Bus API:

  /org/gnome/SettingsDaemon/Smartcard              org.freedesktop.DBus.ObjectManager
      GetManagedObjects() -> a{oa{sa{sv}}}
  /org/gnome/SettingsDaemon/Smartcard/Tokens/slot0 org.gnome.SettingsDaemon.Smartcard.Token
      property IsInserted (b)

Test-only driver interface on /org/gnome/SettingsDaemon/Smartcard:
  org.gnome.SettingsDaemon.Smartcard.Test
      SetInserted(b inserted)   update IsInserted and emit PropertiesChanged
      State() -> s (JSON)

On readiness one line is printed to stdout:
    tuna-smartcard-mock: ready <unique bus name>
"""
import argparse
import json
import os
import signal
import sys
import time

import gi

gi.require_version("Gio", "2.0")
from gi.repository import Gio, GLib  # noqa: E402

BUS_NAME = "org.gnome.SettingsDaemon.Smartcard"
MANAGER_PATH = "/org/gnome/SettingsDaemon/Smartcard"
TOKEN_PATH = "/org/gnome/SettingsDaemon/Smartcard/Tokens/slot0"
OM_IFACE = "org.freedesktop.DBus.ObjectManager"
PROPS_IFACE = "org.freedesktop.DBus.Properties"
TOKEN_IFACE = "org.gnome.SettingsDaemon.Smartcard.Token"
TEST_IFACE = "org.gnome.SettingsDaemon.Smartcard.Test"

INTROSPECTION = f"""
<node>
  <interface name="{OM_IFACE}">
    <method name="GetManagedObjects">
      <arg type="a{{oa{{sa{{sv}}}}}}" name="objects" direction="out"/>
    </method>
    <signal name="InterfacesAdded">
      <arg type="o" name="object_path"/>
      <arg type="a{{sa{{sv}}}}" name="interfaces_and_properties"/>
    </signal>
    <signal name="InterfacesRemoved">
      <arg type="o" name="object_path"/>
      <arg type="as" name="interfaces"/>
    </signal>
  </interface>
  <interface name="{TOKEN_IFACE}">
    <property name="Name" type="s" access="read"/>
    <property name="Driver" type="s" access="read"/>
    <property name="IsInserted" type="b" access="read"/>
    <property name="UsedToLogin" type="b" access="read"/>
  </interface>
  <interface name="{TEST_IFACE}">
    <method name="SetInserted">
      <arg type="b" name="inserted" direction="in"/>
    </method>
    <method name="State">
      <arg type="s" name="state" direction="out"/>
    </method>
  </interface>
</node>
"""


class Refused(Exception):
    def __init__(self, name, message):
        self.name = name
        self.message = message


class MockSmartcard:
    def __init__(self, conn, log_path, inserted):
        self.conn = conn
        self.log_path = log_path
        self.inserted = bool(inserted)

    def record(self, *, kind, interface=TEST_IFACE, member="", sender="", args=None, outcome="ok"):
        entry = {
            "kind": kind,
            "interface": interface,
            "member": member,
            "sender": sender,
            "args": list(args or ()),
            "outcome": outcome,
            "wall": time.time(),
            "mono": time.monotonic(),
        }
        with open(self.log_path, "a", encoding="utf-8") as log:
            log.write(json.dumps(entry, sort_keys=True) + "\n")

    def state(self):
        return {
            "token_path": TOKEN_PATH,
            "inserted": self.inserted,
            "bus_name": self.conn.get_unique_name(),
        }

    def token_props(self):
        return {
            "Name": GLib.Variant("s", "PIV_II"),
            "Driver": GLib.Variant("s", "emulated"),
            "IsInserted": GLib.Variant("b", self.inserted),
            "UsedToLogin": GLib.Variant("b", False),
        }

    def method_call(self, conn, sender, path, interface, member, params, invocation):
        args = params.unpack()
        try:
            if interface == OM_IFACE and path == MANAGER_PATH and member == "GetManagedObjects":
                reply = GLib.Variant(
                    "(a{oa{sa{sv}}})",
                    ({TOKEN_PATH: {TOKEN_IFACE: self.token_props()}},),
                )
                self.record(kind="call", interface=interface, member=member, sender=sender)
                invocation.return_value(reply)
                return
            if interface == TEST_IFACE and path == MANAGER_PATH:
                if member == "SetInserted":
                    (inserted,) = args
                    inserted = bool(inserted)
                    changed = self.inserted != inserted
                    self.inserted = inserted
                    if changed:
                        conn.emit_signal(
                            None,
                            TOKEN_PATH,
                            PROPS_IFACE,
                            "PropertiesChanged",
                            GLib.Variant(
                                "(sa{sv}as)",
                                (TOKEN_IFACE, {"IsInserted": GLib.Variant("b", self.inserted)}, []),
                            ),
                        )
                    self.record(
                        kind="call",
                        interface=interface,
                        member=member,
                        sender=sender,
                        args=[self.inserted, changed],
                    )
                    invocation.return_value(None)
                    return
                if member == "State":
                    invocation.return_value(
                        GLib.Variant("(s)", (json.dumps(self.state(), sort_keys=True),))
                    )
                    return
            raise Refused("org.freedesktop.DBus.Error.UnknownMethod", member)
        except Refused as err:
            self.record(
                kind="call",
                interface=interface,
                member=member,
                sender=sender,
                args=args,
                outcome=f"error:{err.name}:{err.message}",
            )
            invocation.return_dbus_error(err.name, err.message)

    def get_property(self, conn, sender, path, interface, prop):
        if path != TOKEN_PATH or interface != TOKEN_IFACE:
            return None
        return self.token_props().get(prop)


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--address", required=True, help="private session bus address")
    parser.add_argument("--log", required=True, help="JSON-lines call log")
    parser.add_argument("--inserted", action="store_true", help="start with token inserted")
    args = parser.parse_args()

    conn = Gio.DBusConnection.new_for_address_sync(
        args.address,
        Gio.DBusConnectionFlags.AUTHENTICATION_CLIENT
        | Gio.DBusConnectionFlags.MESSAGE_BUS_CONNECTION,
        None,
        None,
    )
    mock = MockSmartcard(conn, args.log, args.inserted)
    node = Gio.DBusNodeInfo.new_for_xml(INTROSPECTION)
    for path, iface in (
        (MANAGER_PATH, OM_IFACE),
        (MANAGER_PATH, TEST_IFACE),
        (TOKEN_PATH, TOKEN_IFACE),
    ):
        conn.register_object(
            path,
            node.lookup_interface(iface),
            mock.method_call,
            mock.get_property,
            None,
        )
    reply = conn.call_sync(
        "org.freedesktop.DBus",
        "/org/freedesktop/DBus",
        "org.freedesktop.DBus",
        "RequestName",
        GLib.Variant("(su)", (BUS_NAME, 4)),  # DO_NOT_QUEUE
        GLib.VariantType("(u)"),
        Gio.DBusCallFlags.NONE,
        5000,
        None,
    )
    if reply.unpack()[0] != 1:
        print(f"tuna-smartcard-mock: {BUS_NAME} is already owned", file=sys.stderr)
        return 1
    mock.record(kind="ready", member="RequestName", sender=conn.get_unique_name(), args=[os.getpid()])

    loop = GLib.MainLoop()
    conn.connect("closed", lambda *_: loop.quit())
    for signum in (signal.SIGTERM, signal.SIGINT):
        GLib.unix_signal_add(GLib.PRIORITY_DEFAULT, signum, lambda: (loop.quit(), False)[1])
    print(f"tuna-smartcard-mock: ready {conn.get_unique_name()}", flush=True)
    loop.run()
    mock.record(kind="exit", member="exit", args=[mock.state()])
    return 0


if __name__ == "__main__":
    sys.exit(main())
