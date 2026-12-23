#!/usr/bin/python3
"""AccountsService + malcontent-timerd stubs for G-WELLBEING-PARENTAL (#1637).

Usage: tuna-malcontent-stub.py LOG

Serves, on the bus at $DBUS_SYSTEM_BUS_ADDRESS (the proof's private
system bus):

- Accounts: only this user's object, and on it only
  com.endlessm.ParentalControls.SessionLimits with LimitType (0: no
  session limits) and DailyLimit. Every read is appended to LOG timestamped
  ("<epoch> SessionLimits.Get LimitType").
- MalcontentTimer1: Child.GetEstimatedTimes, whose login-session entry
  ends when the proof says (appended timestamped:
  "<epoch> GetEstimatedTimes <record type>"), so a gate can prove the
  shell asks only while limits are enabled.

org.tuna.Proof.Malcontent (always owned, so the proof can call it while
the timer name is gone):

- SetLimitType and SetSessionEnd set the policy's type and the estimate,
  each emitting the signal the real service emits.
- EditPolicy moves the estimate's end as a parent editing the policy
  does while timerd has exited idle: only AccountsService announces it,
  with LimitType unchanged.
- FailEstimates makes GetEstimatedTimes return an error, or work again.
- TimerPresent releases or reclaims the timer name.

Writes "ready" when all three names are owned.
"""
import os
import sys
import time

from gi.repository import Gio, GLib

LOG = sys.argv[1]

XML = """
<node>
  <interface name="com.endlessm.ParentalControls.SessionLimits">
    <property name="LimitType" type="u" access="read"/>
    <property name="DailyLimit" type="u" access="read"/>
  </interface>
  <interface name="org.freedesktop.MalcontentTimer1.Child">
    <method name="GetEstimatedTimes">
      <arg type="s" direction="in"/>
      <arg type="t" direction="out"/>
      <arg type="a{s(btttt)}" direction="out"/>
    </method>
    <signal name="EstimatedTimesChanged"/>
  </interface>
  <interface name="org.tuna.Proof.Malcontent">
    <method name="SetLimitType"><arg type="u" direction="in"/></method>
    <method name="SetSessionEnd"><arg type="t" direction="in"/></method>
    <method name="EditPolicy"><arg type="t" direction="in"/></method>
    <method name="FailEstimates"><arg type="b" direction="in"/></method>
    <method name="TimerPresent"><arg type="b" direction="in"/></method>
  </interface>
</node>
"""
NODE = Gio.DBusNodeInfo.new_for_xml(XML)

ACCOUNTS = "org.freedesktop.Accounts"
USER = f"/org/freedesktop/Accounts/User{os.getuid()}"
LIMITS_IFACE = "com.endlessm.ParentalControls.SessionLimits"
TIMER = "org.freedesktop.MalcontentTimer1"
TIMER_PATH = "/org/freedesktop/MalcontentTimer1"
CHILD_IFACE = "org.freedesktop.MalcontentTimer1.Child"
PROOF = "org.tuna.Proof.Malcontent"
PROOF_PATH = "/org/tuna/Proof/Malcontent"
PROOF_IFACE = "org.tuna.Proof.Malcontent"

state = {"LimitType": 0, "DailyLimit": 3600, "session_end": 0, "failing": False}

conn = Gio.DBusConnection.new_for_address_sync(
    os.environ["DBUS_SYSTEM_BUS_ADDRESS"],
    Gio.DBusConnectionFlags.AUTHENTICATION_CLIENT
    | Gio.DBusConnectionFlags.MESSAGE_BUS_CONNECTION,
    None, None)


def log(line):
    with open(LOG, "a") as fh:
        fh.write(f"{time.time():.3f} {line}\n")


def estimated_times(record_type):
    end = state["session_end"]
    if record_type != "login-session" or not end:
        return {}
    return {"": (False, 1, end, 0, 0)}


def limits_changed(c, prop):
    c.emit_signal(None, USER, "org.freedesktop.DBus.Properties", "PropertiesChanged",
                  GLib.Variant("(sa{sv}as)", (
                      LIMITS_IFACE, {prop: GLib.Variant("u", state[prop])}, [])))


def method_call(c, sender, path, iface, method, params, invocation):
    args = params.unpack()
    if method == "GetEstimatedTimes":
        log(f"GetEstimatedTimes {args[0]}")
        if state["failing"]:
            invocation.return_dbus_error("org.freedesktop.DBus.Error.NoReply", "timerd exited")
            return
        invocation.return_value(GLib.Variant(
            "(ta{s(btttt)})", (int(time.time()), estimated_times(args[0]))))
        return
    if method == "SetLimitType":
        state["LimitType"] = args[0]
        limits_changed(c, "LimitType")
    elif method == "SetSessionEnd":
        state["session_end"] = args[0]
        c.emit_signal(None, TIMER_PATH, CHILD_IFACE, "EstimatedTimesChanged", None)
    elif method == "EditPolicy":
        state["session_end"] = args[0]
        state["DailyLimit"] += 60
        limits_changed(c, "DailyLimit")
    elif method == "FailEstimates":
        state["failing"] = args[0]
    elif method == "TimerPresent":
        present(c, TIMER, args[0])
    invocation.return_value(None)


def get_property(c, sender, path, iface, prop):
    log(f"SessionLimits.Get {prop}")
    return GLib.Variant("u", state[prop])


def request(c, name):
    # 4: do not queue. 1 and 4 are "now" and "already the owner".
    reply = c.call_sync("org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus",
                        "RequestName", GLib.Variant("(su)", (name, 4)), None,
                        Gio.DBusCallFlags.NONE, -1, None)
    if reply.unpack()[0] not in (1, 4):
        sys.exit(f"tuna-malcontent-stub: {name} is already owned")


def present(c, name, owned):
    if owned:
        request(c, name)
    else:
        c.call_sync("org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus",
                    "ReleaseName", GLib.Variant("(s)", (name,)), None,
                    Gio.DBusCallFlags.NONE, -1, None)


for object_path, interface in ((USER, LIMITS_IFACE), (TIMER_PATH, CHILD_IFACE),
                               (PROOF_PATH, PROOF_IFACE)):
    conn.register_object(object_path, NODE.lookup_interface(interface), method_call, get_property, None)

for bus_name in (ACCOUNTS, TIMER, PROOF):
    request(conn, bus_name)

print("tuna-malcontent-stub: ready", flush=True)
GLib.MainLoop().run()
