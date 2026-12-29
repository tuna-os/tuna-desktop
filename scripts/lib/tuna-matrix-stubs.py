#!/usr/bin/python3
"""Stand-ins for runa/matrix, on the session bus of its headless session.

Usage: tuna-matrix-stubs.py goa|identity LOG [KEY_FILE]

`goa` is Online Accounts, without an account until org.tuna.Proof.Fixture.Add
on its object. `identity`'s Switch(user, signal) binds another account, not set
up, and says so with Changed only if asked to. `identity` is org.tunaos.Identity1: it takes the recovery key
in KEY_FILE and no other, and logs what was called, never a key.
"""
import sys

from gi.repository import Gio, GLib

role, log = sys.argv[1], open(sys.argv[2], "a", buffering=1)
bus = Gio.bus_get_sync(Gio.BusType.SESSION)
USER = "@ada:example.org"
state = {"account": False, "set_up": False, "published": False}

SWITCH = """<node><interface name="org.tuna.Proof.Switch">
  <method name="Switch"><arg type="s" direction="in"/><arg type="b" direction="in"/></method>
</interface></node>"""
FIXTURE = """<node><interface name="org.tuna.Proof.Fixture"><method name="Add"/></interface></node>"""
GOA_PATH = "/org/gnome/OnlineAccounts"
MATRIX = "org.gnome.OnlineAccounts.Matrix"
MANAGER = """<node><interface name="org.freedesktop.DBus.ObjectManager">
  <method name="GetManagedObjects"><arg type="a{oa{sa{sv}}}" direction="out"/></method>
</interface></node>"""
IDENTITY = """<node><interface name="org.tunaos.Identity1">
  <method name="WhoAmI"><arg type="a{sv}" direction="out"/></method>
  <method name="ListAccounts"><arg type="as" direction="out"/></method>
  <method name="UseRecoveryKey"><arg type="s" direction="in"/><arg type="s" direction="out"/></method>
  <method name="SetPublishedFor"><arg type="s" direction="in"/><arg type="b" direction="in"/></method>
  <signal name="Changed"><arg type="as"/></signal>
</interface></node>"""


def account():
    return {GOA_PATH + "/Accounts/1": {MATRIX: {"UserId": GLib.Variant("s", USER),
                                                "DeviceId": GLib.Variant("s", "DEVICE")}}}


def goa(_bus, _sender, _path, _interface, method, _parameters, invocation):
    print(method, file=log)
    if method == "Add":
        state["account"] = True
        invocation.return_value(None)
        bus.emit_signal(None, GOA_PATH, "org.freedesktop.DBus.ObjectManager", "InterfacesAdded",
                        GLib.Variant("(oa{sa{sv}})", next(iter(account().items()))))
    else:
        objects = account() if state["account"] else {}
        invocation.return_value(GLib.Variant("(a{oa{sa{sv}}})", (objects,)))


def identity(_bus, _sender, path, interface, method, parameters, invocation):
    global USER
    if method == "Switch":
        USER, signal = parameters.unpack()
        state.update(set_up=False, published=False)
        invocation.return_value(None)
        if signal:
            bus.emit_signal(None, "/org/tunaos/Identity1", "org.tunaos.Identity1", "Changed",
                            GLib.Variant("(as)", ([USER],)))
        return
    if method == "WhoAmI":
        print(method, file=log)
        flags = {"cross-signed": state["set_up"], "backed-up": state["set_up"],
                 "published": state["published"], "credentials-valid": True}
        reply = {k: GLib.Variant("b", v) for k, v in flags.items()}
        reply["user-id"] = GLib.Variant("s", USER)
        invocation.return_value(GLib.Variant("(a{sv})", (reply,)))
        return
    if method == "ListAccounts":
        invocation.return_value(GLib.Variant("(as)", ([USER],)))
        return
    if method == "UseRecoveryKey":
        with open(sys.argv[3], encoding="utf-8") as file:
            right = parameters.unpack()[0] == file.read().strip()
        print(method, "right" if right else "wrong", file=log)
        if not right:
            invocation.return_dbus_error("org.tunaos.Identity1.Error.BadRecoveryKey", "no")
            return
        state["set_up"] = True
        invocation.return_value(GLib.Variant("(s)", ("backed-up",)))
    else:
        user_id, publish = parameters.unpack()
        if user_id != USER:
            print(method, "refused", user_id, file=log)
            invocation.return_dbus_error("org.tunaos.Identity1.Error.AccountChanged", "no")
            return
        state["published"] = publish
        print(method, publish, file=log)
        invocation.return_value(None)
    bus.emit_signal(None, path, interface, "Changed", GLib.Variant("(as)", ([USER],)))


def serve(name, path, xml, call):
    for interface in Gio.DBusNodeInfo.new_for_xml(xml).interfaces:
        bus.register_object(path, interface, call, None, None)
    if name:
        Gio.bus_own_name_on_connection(bus, name, Gio.BusNameOwnerFlags.DO_NOT_QUEUE,
                                       lambda *_: print("ready", file=log), None)


if role == "goa":
    serve(None, GOA_PATH, FIXTURE, goa)
    serve("org.gnome.OnlineAccounts", GOA_PATH, MANAGER, goa)
else:
    serve("org.tunaos.Identity1", "/org/tunaos/Identity1", IDENTITY, identity)
    serve(None, "/org/tunaos/Identity1", SWITCH, identity)
GLib.MainLoop().run()
