#!/usr/bin/python3
"""AccountsService + malcontent-timerd stubs for G-WELLBEING-PARENTAL (#1637).

Usage: tuna-malcontent-stub.py LOG

Serves, on the bus at $DBUS_SYSTEM_BUS_ADDRESS (the proof's private
system bus):

- Accounts: FindUserById for this user, and only this user's object, on it
  only com.endlessm.ParentalControls.SessionLimits with LimitType (0: no
  session limits) and DailyLimit, and AppFilter with the apps that are
  blocked, or the only ones that are not. Every read is appended to LOG
  timestamped ("<epoch> SessionLimits.Get LimitType",
  "<epoch> AppFilter.Get AppFilter").
- MalcontentTimer1: Child.GetEstimatedTimes, whose login-session entry
  ends when the proof says (appended timestamped:
  "<epoch> GetEstimatedTimes <record type>"), so a gate can prove the
  shell asks only while limits are enabled.
  Child.RecordUsage appends each entry
  ("<epoch> RecordUsage <record type> <start> <end>") and emits
  EstimatedTimesChanged, as timerd does. An empty array, an entry that
  starts after it ends, another record type or an identifier is refused
  with timerd's InvalidRecord error and logged
  ("<epoch> RecordUsage rejected <why>"). End times in the future are not
  checked: the proof drives the shell with a controlled clock.
  Child.RequestExtension returns a fresh object path as the request's
  cookie and appends "<epoch> RequestExtension <record type> <duration>";
  another record type or an identifier is refused with InvalidRecord.
  Unlike timerd, the stub asks polkit nothing: the proof is the parent.

org.tuna.Proof.Malcontent (always owned, so the proof can call it while
the timer name is gone):

- SetLimitType and SetSessionEnd set the policy's type and the estimate,
  each emitting the signal the real service emits.
- EditPolicy moves the estimate's end as a parent editing the policy
  does while timerd has exited idle: only AccountsService announces it,
  with LimitType unchanged.
- SetAppFilter sets the list of apps, and whether only those are allowed.
  As AccountsService does, the signal names the property without its value.
- HideAppFilter leaves the list out of what is read, as AccountsService
  does for who may not read it, or puts it back, with that signal.
- FailEstimates makes GetEstimatedTimes return an error, or work again.
- AnswerExtension answers the last RequestExtension with
  ExtensionResponse: granted, with the estimate's end moved to the given
  time and announced, or refused for 0.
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
  <interface name="org.freedesktop.Accounts">
    <method name="FindUserById">
      <arg type="x" direction="in"/>
      <arg type="o" direction="out"/>
    </method>
  </interface>
  <interface name="com.endlessm.ParentalControls.AppFilter">
    <property name="AppFilter" type="(bas)" access="read"/>
  </interface>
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
    <method name="RecordUsage">
      <arg type="a(ttss)" direction="in"/>
    </method>
    <method name="RequestExtension">
      <arg type="s" direction="in"/>
      <arg type="s" direction="in"/>
      <arg type="t" direction="in"/>
      <arg type="a{sv}" direction="in"/>
      <arg type="o" direction="out"/>
    </method>
    <signal name="EstimatedTimesChanged"/>
    <signal name="ExtensionResponse">
      <arg type="b"/>
      <arg type="o"/>
      <arg type="a{sv}"/>
    </signal>
  </interface>
  <interface name="org.tuna.Proof.Malcontent">
    <method name="SetLimitType"><arg type="u" direction="in"/></method>
    <method name="SetSessionEnd"><arg type="t" direction="in"/></method>
    <method name="EditPolicy"><arg type="t" direction="in"/></method>
    <method name="SetAppFilter">
      <arg type="b" direction="in"/>
      <arg type="as" direction="in"/>
    </method>
    <method name="HideAppFilter"><arg type="b" direction="in"/></method>
    <method name="FailEstimates"><arg type="b" direction="in"/></method>
    <method name="AnswerExtension"><arg type="t" direction="in"/></method>
    <method name="TimerPresent"><arg type="b" direction="in"/></method>
  </interface>
</node>
"""
NODE = Gio.DBusNodeInfo.new_for_xml(XML)

ACCOUNTS = "org.freedesktop.Accounts"
ACCOUNTS_PATH = "/org/freedesktop/Accounts"
FILTER_IFACE = "com.endlessm.ParentalControls.AppFilter"
USER = f"/org/freedesktop/Accounts/User{os.getuid()}"
LIMITS_IFACE = "com.endlessm.ParentalControls.SessionLimits"
TIMER = "org.freedesktop.MalcontentTimer1"
TIMER_PATH = "/org/freedesktop/MalcontentTimer1"
CHILD_IFACE = "org.freedesktop.MalcontentTimer1.Child"
PROOF = "org.tuna.Proof.Malcontent"
PROOF_PATH = "/org/tuna/Proof/Malcontent"
PROOF_IFACE = "org.tuna.Proof.Malcontent"

state = {"LimitType": 0, "DailyLimit": 3600, "session_end": 0, "failing": False,
         "extensions": 0, "AppFilter": (False, []), "filter_hidden": False}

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


def invalid_record(entries):
    if not entries:
        return "no entries"
    for start, end, record_type, identifier in entries:
        if start > end:
            return f"start {start} is after end {end}"
        if record_type != "login-session":
            return f"record type {record_type!r}"
        if identifier:
            return f"identifier {identifier!r}"
    return None


def estimates_changed(c):
    c.emit_signal(None, TIMER_PATH, CHILD_IFACE, "EstimatedTimesChanged", None)


def extension_cookie():
    return f"{TIMER_PATH}/ExtensionRequest{state['extensions']}"


def limits_changed(c, prop):
    c.emit_signal(None, USER, "org.freedesktop.DBus.Properties", "PropertiesChanged",
                  GLib.Variant("(sa{sv}as)", (
                      LIMITS_IFACE, {prop: GLib.Variant("u", state[prop])}, [])))


def filter_changed(c):
    c.emit_signal(None, USER, "org.freedesktop.DBus.Properties", "PropertiesChanged",
                  GLib.Variant("(sa{sv}as)", (FILTER_IFACE, {}, ["AppFilter"])))


def method_call(c, sender, path, iface, method, params, invocation):
    args = params.unpack()
    if method == "FindUserById":
        if args[0] == os.getuid():
            invocation.return_value(GLib.Variant("(o)", (USER,)))
        else:
            invocation.return_dbus_error("org.freedesktop.Accounts.Error.Failed", "unknown user")
        return
    if method == "GetEstimatedTimes":
        log(f"GetEstimatedTimes {args[0]}")
        if state["failing"]:
            invocation.return_dbus_error("org.freedesktop.DBus.Error.NoReply", "timerd exited")
            return
        invocation.return_value(GLib.Variant(
            "(ta{s(btttt)})", (int(time.time()), estimated_times(args[0]))))
        return
    if method == "RecordUsage":
        reason = invalid_record(args[0])
        if reason:
            log(f"RecordUsage rejected {reason}")
            invocation.return_dbus_error(f"{CHILD_IFACE}.Error.InvalidRecord", reason)
            return
        for start, end, record_type, _identifier in args[0]:
            log(f"RecordUsage {record_type} {start} {end}")
        invocation.return_value(None)
        estimates_changed(c)
        return
    if method == "RequestExtension":
        record_type, identifier, duration, _extra_data = args
        if record_type != "login-session" or identifier:
            invocation.return_dbus_error(
                f"{CHILD_IFACE}.Error.InvalidRecord",
                f"record type {record_type!r}, identifier {identifier!r}")
            return
        log(f"RequestExtension {record_type} {duration}")
        state["extensions"] += 1
        invocation.return_value(GLib.Variant("(o)", (extension_cookie(),)))
        return
    if method == "AnswerExtension":
        if not state["extensions"]:
            invocation.return_dbus_error(f"{PROOF_IFACE}.Error.NoRequest", "nothing was requested")
            return
        c.emit_signal(None, TIMER_PATH, CHILD_IFACE, "ExtensionResponse",
                      GLib.Variant("(boa{sv})", (args[0] != 0, extension_cookie(), {})))
        if args[0]:
            state["session_end"] = args[0]
            estimates_changed(c)
        invocation.return_value(None)
        return
    if method == "SetLimitType":
        state["LimitType"] = args[0]
        limits_changed(c, "LimitType")
    elif method == "SetSessionEnd":
        state["session_end"] = args[0]
        estimates_changed(c)
    elif method == "EditPolicy":
        state["session_end"] = args[0]
        state["DailyLimit"] += 60
        limits_changed(c, "DailyLimit")
    elif method == "SetAppFilter":
        state["AppFilter"] = args
        filter_changed(c)
    elif method == "HideAppFilter":
        state["filter_hidden"] = args[0]
        filter_changed(c)
    elif method == "FailEstimates":
        state["failing"] = args[0]
    elif method == "TimerPresent":
        present(c, TIMER, args[0])
    invocation.return_value(None)


def get_property(c, sender, path, iface, prop):
    if iface == FILTER_IFACE:
        log(f"AppFilter.Get {prop}")
        return None if state["filter_hidden"] else GLib.Variant("(bas)", state[prop])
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


for object_path, interface in ((ACCOUNTS_PATH, ACCOUNTS), (USER, FILTER_IFACE), (USER, LIMITS_IFACE), (TIMER_PATH, CHILD_IFACE),
                               (PROOF_PATH, PROOF_IFACE)):
    conn.register_object(object_path, NODE.lookup_interface(interface), method_call, get_property, None)

for bus_name in (ACCOUNTS, TIMER, PROOF):
    request(conn, bus_name)

print("tuna-malcontent-stub: ready", flush=True)
GLib.MainLoop().run()
