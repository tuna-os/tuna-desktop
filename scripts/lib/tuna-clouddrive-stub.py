#!/usr/bin/python3
"""The cloud drive service and the file manager for the Cloud Drives proof
(#1978). Emulated: nothing is synced and no storage service is contacted.

Usage: tuna-clouddrive-stub.py LOG

Owns org.tuna.CloudDrive on the session bus and serves, from
org.tuna.CloudDrive1 (docs/adr/0020-cloud-drive-service.md), the members
the shell uses: ListFolders, GetStatus, GetPauseReason, SetPaused,
PauseReasonChanged, StatusChanged, ConflictCreated, ListHeld,
AcceptLocalFiles, HeldFilesChanged, UnsyncedCounted, ListUnsynced and
RemoveFolder. It starts up to date, without a folder and with nothing held.
AcceptLocalFiles releases the held files if the paths are those listed, and
fails with HeldChanged if not. RemoveFolder, which removes nothing, succeeds
if the paths are those ListUnsynced gives, and fails with UnsyncedChanged if
not. SetPaused changes the state and the reason:
"user" for true, none for false. As the real service does,
PauseReasonChanged and StatusChanged are sent only for a change, in that
order. Also owns org.freedesktop.FileManager1, whose ShowItems
only records the call.

Every call is appended to LOG as "TIME call METHOD ARGS pid=PID
comm=COMM" (the caller's process, from the bus).
org.tuna.Proof.Fixture.Set(STATE, FILES, FOLDERS) sets all of it the way
the service would on its own, but not the pause reason, which
SetPauseReason(REASON) sets alone. Conflict(FILE, COPY) sends
ConflictCreated, Hold(ROOT, PATHS) sets the held files of a folder,
Unsynced(ROOT, FILES) sends UnsyncedCounted, and SetUnsynced(ROOT, PATHS)
sets what ListUnsynced gives. CallPrompter(MEMBER) calls that member of the
shell's share prompter from this connection, the owner of org.tuna.CloudDrive,
and returns the D-Bus error name, or "" for a reply. All are logged as
"fixture". AskConfirm() calls Confirm with no timeout and returns at once;
the reply is logged as "answer Confirm true", "false" or the error name.
"""
import sys
import time

from gi.repository import Gio, GLib

LOG = sys.argv[1]
NAME = "org.tuna.CloudDrive"
PATH = "/org/tuna/CloudDrive"
CLOUD = "org.tuna.CloudDrive1"
FIXTURE = "org.tuna.Proof.Fixture"
FILES = "org.freedesktop.FileManager1"
FILES_PATH = "/org/freedesktop/FileManager1"

XML = """
<node>
  <interface name="org.tuna.CloudDrive1">
    <method name="ListFolders"><arg type="a(ss)" direction="out"/></method>
    <method name="GetStatus">
      <arg type="s" direction="out"/><arg type="u" direction="out"/>
    </method>
    <method name="GetPauseReason"><arg type="s" direction="out"/></method>
    <method name="SetPaused"><arg type="b" direction="in"/></method>
    <method name="ListHeld">
      <arg type="s" direction="in"/><arg type="as" direction="out"/>
    </method>
    <method name="AcceptLocalFiles">
      <arg type="s" direction="in"/><arg type="as" direction="in"/>
    </method>
    <method name="ListUnsynced">
      <arg type="s" direction="in"/><arg type="as" direction="out"/>
    </method>
    <method name="RemoveFolder">
      <arg type="s" direction="in"/><arg type="as" direction="in"/>
    </method>
    <signal name="HeldFilesChanged"><arg type="s"/></signal>
    <signal name="UnsyncedCounted"><arg type="s"/><arg type="x"/></signal>
    <signal name="PauseReasonChanged"><arg type="s"/></signal>
    <signal name="StatusChanged"><arg type="s"/><arg type="u"/></signal>
    <signal name="ConflictCreated"><arg type="s"/><arg type="s"/></signal>
  </interface>
  <interface name="org.tuna.Proof.Fixture">
    <method name="Set">
      <arg type="s" direction="in"/><arg type="u" direction="in"/>
      <arg type="a(ss)" direction="in"/>
    </method>
    <method name="SetPauseReason"><arg type="s" direction="in"/></method>
    <method name="Hold">
      <arg type="s" direction="in"/><arg type="as" direction="in"/>
    </method>
    <method name="Unsynced">
      <arg type="s" direction="in"/><arg type="x" direction="in"/>
    </method>
    <method name="SetUnsynced">
      <arg type="s" direction="in"/><arg type="as" direction="in"/>
    </method>
    <method name="CallPrompter">
      <arg type="s" direction="in"/><arg type="s" direction="out"/>
    </method>
    <method name="AskConfirm"/>
    <method name="Conflict">
      <arg type="s" direction="in"/><arg type="s" direction="in"/>
    </method>
  </interface>
  <interface name="org.freedesktop.FileManager1">
    <method name="ShowItems">
      <arg type="as" direction="in"/><arg type="s" direction="in"/>
    </method>
  </interface>
</node>
"""
NODE = Gio.DBusNodeInfo.new_for_xml(XML)

service = {"status": ("up-to-date", 0), "reason": "", "folders": [], "held": {},
           "unsynced": {}}
session = Gio.bus_get_sync(Gio.BusType.SESSION, None)


def log(line):
    with open(LOG, "a", encoding="utf-8") as fh:
        fh.write(f"{time.time():.3f} {line}\n")


def caller(sender):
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


def set_status(state, files):
    if service["status"] == (state, files):
        return
    service["status"] = (state, files)
    session.emit_signal(None, PATH, CLOUD, "StatusChanged",
                        GLib.Variant("(su)", service["status"]))


def set_reason(reason):
    if service["reason"] == reason:
        return
    service["reason"] = reason
    session.emit_signal(None, PATH, CLOUD, "PauseReasonChanged",
                        GLib.Variant("(s)", (reason,)))


def set_held(root, paths):
    if service["held"].get(root, []) == paths:
        return
    service["held"][root] = paths
    session.emit_signal(None, PATH, CLOUD, "HeldFilesChanged",
                        GLib.Variant("(s)", (root,)))


def cloud_call(c, sender, path, iface, method, params, invocation):
    log(f"call {method} {params.print_(False)} {caller(sender)}")
    if method == "ListFolders":
        invocation.return_value(GLib.Variant("(a(ss))", (service["folders"],)))
    elif method == "GetStatus":
        invocation.return_value(GLib.Variant("(su)", service["status"]))
    elif method == "GetPauseReason":
        invocation.return_value(GLib.Variant("(s)", (service["reason"],)))
    elif method == "ListHeld":
        held = service["held"].get(params.unpack()[0], [])
        invocation.return_value(GLib.Variant("(as)", (held,)))
    elif method == "AcceptLocalFiles":
        root, paths = params.unpack()
        if sorted(paths) != sorted(service["held"].get(root, [])):
            invocation.return_dbus_error(
                "org.tuna.CloudDrive.Error.HeldChanged", "these are not the held files")
            return
        set_held(root, [])
        invocation.return_value(None)
    elif method == "ListUnsynced":
        unsynced = service["unsynced"].get(params.unpack()[0], [])
        invocation.return_value(GLib.Variant("(as)", (unsynced,)))
    elif method == "RemoveFolder":
        root, paths = params.unpack()
        if sorted(paths) != sorted(service["unsynced"].get(root, [])):
            invocation.return_dbus_error(
                "org.tuna.CloudDrive.Error.UnsyncedChanged",
                "these are not the files that are not synced")
            return
        invocation.return_value(None)
    else:
        paused = params.unpack()[0]
        files = service["status"][1]
        set_reason("user" if paused else "")
        set_status("paused" if paused else "syncing" if files else "up-to-date", files)
        invocation.return_value(None)


def share_values():
    return {key: GLib.Variant("s", value) for key, value in (
        ("operation", "share"), ("recipient-kind", "public-link"),
        ("file-name", "plan.odt"), ("path", "plan.odt"), ("drive", "Proof Drive"),
        ("host", "cloud.example"), ("new-access", "view"))}


def ask_confirm():
    def done(bus, result):
        try:
            answer = str(bus.call_finish(result).unpack()[0]).lower()
        except GLib.Error as e:
            answer = Gio.DBusError.get_remote_error(e) or e.message
        log(f"answer Confirm {answer}")

    session.call("org.tuna.Shell.SharePrompter", "/org/tuna/Shell/SharePrompter",
                 "org.tuna.Shell.SharePrompter1", "Confirm",
                 GLib.Variant("(a{sv})", (share_values(),)), GLib.VariantType("(b)"),
                 Gio.DBusCallFlags.NONE, GLib.MAXINT32, None, done)


def call_prompter(member, invocation):
    values = share_values()
    args = {"Confirm": GLib.Variant("(a{sv})", (values,)),
            "Cancel": None,
            "ShowLink": GLib.Variant("(s)", ("https://cloud.example/s/proof",)),
            "Warn": GLib.Variant("(a{sv})", ({"file-name": values["file-name"]},))}[member]

    def done(bus, result):
        try:
            bus.call_finish(result)
            error = ""
        except GLib.Error as e:
            error = Gio.DBusError.get_remote_error(e) or e.message
        invocation.return_value(GLib.Variant("(s)", (error,)))

    session.call("org.tuna.Shell.SharePrompter", "/org/tuna/Shell/SharePrompter",
                 "org.tuna.Shell.SharePrompter1", member, args, None,
                 Gio.DBusCallFlags.NONE, 10000, None, done)


def fixture_call(c, sender, path, iface, method, params, invocation):
    log(f"fixture {params.print_(False)}")
    if method == "CallPrompter":
        call_prompter(params.unpack()[0], invocation)
        return
    if method == "AskConfirm":
        ask_confirm()
    elif method == "Hold":
        set_held(*params.unpack())
    elif method == "SetUnsynced":
        root, paths = params.unpack()
        service["unsynced"][root] = paths
    elif method == "Conflict":
        session.emit_signal(None, PATH, CLOUD, "ConflictCreated", params)
    elif method == "Unsynced":
        session.emit_signal(None, PATH, CLOUD, "UnsyncedCounted", params)
    elif method == "SetPauseReason":
        set_reason(params.unpack()[0])
    else:
        state, files, service["folders"] = params.unpack()
        set_status(state, files)
    invocation.return_value(None)


def files_call(c, sender, path, iface, method, params, invocation):
    log(f"call {method} {params.print_(False)} {caller(sender)}")
    invocation.return_value(None)


for object_path, name, handler in ((PATH, CLOUD, cloud_call), (PATH, FIXTURE, fixture_call),
                                   (FILES_PATH, FILES, files_call)):
    session.register_object(object_path, NODE.lookup_interface(name), handler, None, None)
# DO_NOT_QUEUE: a real service already on the bus fails the proof.
for name in (FILES, NAME):
    owned = session.call_sync("org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus",
                              "RequestName", GLib.Variant("(su)", (name, 4)),
                              GLib.VariantType("(u)"), Gio.DBusCallFlags.NONE, -1, None)
    if owned.unpack()[0] != 1:
        sys.exit(f"tuna-clouddrive-stub: {name} is already owned")
print("tuna-clouddrive-stub: ready", flush=True)
GLib.MainLoop().run()
