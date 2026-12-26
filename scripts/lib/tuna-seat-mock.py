#!/usr/bin/env python3
"""logind's seat and AccountsService for scripts/tuna-lock-auth-proof (#1454).

Usage: tuna-seat-mock.py --address BUS --log FILE.jsonl [--gdm]

Owns org.freedesktop.login1 and org.freedesktop.Accounts on the private bus
at BUS (never the host's system bus) with what the lock screen's
"Log in as another user" button reads and calls: AccountsService's
HasMultipleUsers, and logind's GetUser, GetSessionByPID, GetSeat and
ActivateSessionOnSeat, the user's Sessions, seat0's CanMultiSession and
Sessions, and two sessions on seat0: c1, this user's active Wayland one, and
c5, GDM's login screen (class greeter, service gdm-launch-environment).
c1's Service is not GDM's, so the compositor keeps its own PAM helpers.

The machine starts with one user. SetHasMultipleUsers on the test interface
org.freedesktop.Accounts.Test (same object) changes that, with the
PropertiesChanged AccountsService sends:
    gdbus call --address BUS --dest org.freedesktop.Accounts \\
        --object-path /org/freedesktop/Accounts \\
        --method org.freedesktop.Accounts.Test.SetHasMultipleUsers true

With --gdm it also owns org.gnome.DisplayManager, whose LocalDisplayFactory's
CreateTransientDisplay is how libgdm gets a login screen when there is none.
SetLoginSession false on the test interface takes c5 away.

ActivateSessionOnSeat only records the call: no seat changes hands. Every
method call is appended to FILE.jsonl as one JSON object (interface, member,
args, outcome). On readiness one line is printed to stdout:
    tuna-seat-mock: ready
"""
import argparse
import json
import os
import signal
import sys

import gi

gi.require_version("Gio", "2.0")
from gi.repository import Gio, GLib  # noqa: E402

LOGIND = "org.freedesktop.login1"
ACCOUNTS = "org.freedesktop.Accounts"
ACCOUNTS_PATH = "/org/freedesktop/Accounts"
ACCOUNTS_TEST = f"{ACCOUNTS}.Test"
GDM = "org.gnome.DisplayManager"
GDM_FACTORY = "/org/gnome/DisplayManager/LocalDisplayFactory"
ROOT = "/org/freedesktop/login1"
USER = f"{ROOT}/user/self"
SEAT = f"{ROOT}/seat/seat0"
SESSION = ROOT + "/session/{}"

INTROSPECTION = f"""
<node>
  <interface name="{LOGIND}.Manager">
    <method name="GetUser"><arg type="u" direction="in"/><arg type="o" direction="out"/></method>
    <method name="GetSession"><arg type="s" direction="in"/><arg type="o" direction="out"/></method>
    <method name="GetSessionByPID"><arg type="u" direction="in"/><arg type="o" direction="out"/></method>
    <method name="GetSeat"><arg type="s" direction="in"/><arg type="o" direction="out"/></method>
    <method name="ActivateSessionOnSeat">
      <arg type="s" direction="in"/><arg type="s" direction="in"/>
    </method>
  </interface>
  <interface name="{LOGIND}.User">
    <property name="Sessions" type="a(so)" access="read"/>
  </interface>
  <interface name="{LOGIND}.Seat">
    <property name="CanMultiSession" type="b" access="read"/>
    <property name="Sessions" type="a(so)" access="read"/>
  </interface>
  <interface name="{LOGIND}.Session">
    <method name="SetLockedHint"><arg type="b" direction="in"/></method>
    <signal name="Lock"/>
    <signal name="Unlock"/>
    <property name="Id" type="s" access="read"/>
    <property name="Class" type="s" access="read"/>
    <property name="State" type="s" access="read"/>
    <property name="Service" type="s" access="read"/>
    <property name="Type" type="s" access="read"/>
    <property name="Seat" type="(so)" access="read"/>
  </interface>
  <interface name="{ACCOUNTS}">
    <property name="HasMultipleUsers" type="b" access="read"/>
  </interface>
  <interface name="{ACCOUNTS_TEST}">
    <method name="SetHasMultipleUsers"><arg type="b" direction="in"/></method>
    <method name="SetLoginSession"><arg type="b" direction="in"/></method>
  </interface>
  <interface name="{GDM}.LocalDisplayFactory">
    <method name="CreateTransientDisplay"><arg type="o" direction="out"/></method>
  </interface>
</node>
"""


def session(ident, kind, state, service):
    return {
        "Id": GLib.Variant("s", ident),
        "Class": GLib.Variant("s", kind),
        "State": GLib.Variant("s", state),
        "Service": GLib.Variant("s", service),
        "Type": GLib.Variant("s", "wayland"),
        "Seat": GLib.Variant("(so)", ("seat0", SEAT)),
    }


def session_list(*idents):
    return GLib.Variant("a(so)", [(ident, SESSION.format(ident)) for ident in idents])


OBJECTS = {
    (ROOT, f"{LOGIND}.Manager"): {},
    (USER, f"{LOGIND}.User"): {"Sessions": session_list("c1")},
    (SEAT, f"{LOGIND}.Seat"): {
        "CanMultiSession": GLib.Variant("b", True),
        "Sessions": session_list("c1", "c5"),
    },
    (SESSION.format("c1"), f"{LOGIND}.Session"): session("c1", "user", "active", "tuna-proof"),
    (SESSION.format("c5"), f"{LOGIND}.Session"): session(
        "c5", "greeter", "online", "gdm-launch-environment"),
    (ACCOUNTS_PATH, ACCOUNTS): {"HasMultipleUsers": GLib.Variant("b", False)},
    (ACCOUNTS_PATH, ACCOUNTS_TEST): {},
}


def answer(member, args):
    """The reply to one call, or None for a name logind does not know."""
    if member == "GetUser" and args == (os.getuid(),):
        return GLib.Variant("(o)", (USER,))
    if member == "GetSessionByPID":
        return GLib.Variant("(o)", (SESSION.format("c1"),))
    if member == "GetSession" and args[0] in ("c1", "c5", "auto"):
        return GLib.Variant("(o)", (SESSION.format("c5" if args[0] == "c5" else "c1"),))
    if member == "GetSeat" and args == ("seat0",):
        return GLib.Variant("(o)", (SEAT,))
    if member == "CreateTransientDisplay":
        return GLib.Variant("(o)", ("/org/gnome/DisplayManager/Displays/1",))
    if member in ("SetLockedHint", "SetHasMultipleUsers", "SetLoginSession") or (
            member == "ActivateSessionOnSeat" and args == ("c5", "seat0")):
        return GLib.Variant("()", ())
    return None


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--address", required=True,
                        help="private bus address (never the host system bus)")
    parser.add_argument("--log", required=True, help="JSON-lines call log")
    parser.add_argument("--gdm", action="store_true", help="also stand in for GDM")
    options = parser.parse_args()
    log = open(options.log, "a", buffering=1, encoding="utf-8")

    def method_call(conn, _sender, _path, iface, member, params, invocation):
        args = params.unpack()
        reply = answer(member, args)
        if member == "SetHasMultipleUsers":
            changed = {"HasMultipleUsers": GLib.Variant("b", args[0])}
            OBJECTS[ACCOUNTS_PATH, ACCOUNTS].update(changed)
            conn.emit_signal(None, ACCOUNTS_PATH, "org.freedesktop.DBus.Properties", "PropertiesChanged",
                             GLib.Variant("(sa{sv}as)", (ACCOUNTS, changed, [])))
        if member == "SetLoginSession":
            idents = ("c1", "c5") if args[0] else ("c1",)
            OBJECTS[SEAT, f"{LOGIND}.Seat"]["Sessions"] = session_list(*idents)
        log.write(json.dumps({"interface": iface, "member": member, "args": list(args),
                              "outcome": "refused" if reply is None else "ok"}, sort_keys=True) + "\n")
        if reply is None:
            invocation.return_dbus_error(f"{LOGIND}.NoSuchSession", f"{member}{args}")
        else:
            invocation.return_value(reply)

    def get_property(_conn, _sender, path, iface, name):
        return OBJECTS[path, iface][name]

    conn = Gio.DBusConnection.new_for_address_sync(
        options.address,
        Gio.DBusConnectionFlags.AUTHENTICATION_CLIENT
        | Gio.DBusConnectionFlags.MESSAGE_BUS_CONNECTION,
        None, None)
    node = Gio.DBusNodeInfo.new_for_xml(INTROSPECTION)
    if options.gdm:
        OBJECTS[GDM_FACTORY, f"{GDM}.LocalDisplayFactory"] = {}
    for path, iface in OBJECTS:
        conn.register_object(path, node.lookup_interface(iface), method_call, get_property, None)
    # AccountsService last: the shell reads everything when it appears.
    for name in (*([GDM] if options.gdm else []), LOGIND, ACCOUNTS):
        reply = conn.call_sync("org.freedesktop.DBus", "/org/freedesktop/DBus",
                               "org.freedesktop.DBus", "RequestName",
                               GLib.Variant("(su)", (name, 4)),  # DO_NOT_QUEUE
                               GLib.VariantType("(u)"), Gio.DBusCallFlags.NONE, 5000, None)
        if reply.unpack()[0] != 1:  # PRIMARY_OWNER
            print(f"tuna-seat-mock: {name} is already owned", file=sys.stderr)
            return 1

    loop = GLib.MainLoop()
    conn.connect("closed", lambda *_: loop.quit())
    for signum in (signal.SIGTERM, signal.SIGINT):
        GLib.unix_signal_add(GLib.PRIORITY_DEFAULT, signum, lambda: (loop.quit(), False)[1])
    print("tuna-seat-mock: ready", flush=True)
    loop.run()
    return 0


if __name__ == "__main__":
    sys.exit(main())
