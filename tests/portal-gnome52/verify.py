#!/usr/bin/python3
"""Verify xdg-desktop-portal-gnome 52 (main) starts a ScreenCast stream with
pipewire-serial matching the live PipeWire node's object.serial."""
import importlib.util
import json
import os
from pathlib import Path
import subprocess
import sys
import time
from gi.repository import Gio, GLib

GATE = "G-PORTAL-GNOME52-SERIAL"
OUT = Path(sys.argv[1])
ASSERTIONS = Path(sys.argv[2])

dump_spec = importlib.util.spec_from_file_location(
    "tuna_pipewire_dump", "/repo/scripts/lib/tuna-pipewire-dump.py"
)
dump_module = importlib.util.module_from_spec(dump_spec)
dump_spec.loader.exec_module(dump_module)


def fail(reason):
    ASSERTIONS.write_text(f"{GATE} fail {reason}\n")
    OUT.with_name("verify.exit").write_text("fail\n")
    raise RuntimeError(reason)


bus = Gio.bus_get_sync(Gio.BusType.SESSION, None)


def prop_get(dest, path, iface, prop):
    val = bus.call_sync(
        dest,
        path,
        "org.freedesktop.DBus.Properties",
        "Get",
        GLib.Variant("(ss)", (iface, prop)),
        GLib.VariantType("(v)"),
        Gio.DBusCallFlags.NONE,
        10000,
        None,
    ).unpack()[0]
    return val


mutter_version = prop_get(
    "org.gnome.Mutter.ScreenCast",
    "/org/gnome/Mutter/ScreenCast",
    "org.gnome.Mutter.ScreenCast",
    "Version",
)
if mutter_version != 5:
    fail(f"expected org.gnome.Mutter.ScreenCast Version 5, got {mutter_version!r}")

impl_version = prop_get(
    "org.freedesktop.impl.portal.desktop.gnome",
    "/org/freedesktop/portal/desktop",
    "org.freedesktop.impl.portal.ScreenCast",
    "version",
)
if impl_version != 6:
    fail(f"expected GNOME 52 impl ScreenCast version 6, got {impl_version!r}")

responses = {}


def on_response(_conn, _sender, path, _iface, _signal, params, _data):
    responses[path] = params.unpack()


bus.signal_subscribe(
    None,
    "org.freedesktop.portal.Request",
    "Response",
    None,
    None,
    Gio.DBusSignalFlags.NONE,
    on_response,
    None,
)


def call(iface, method, args, path="/org/freedesktop/portal/desktop"):
    return bus.call_sync(
        "org.freedesktop.portal.Desktop",
        path,
        iface,
        method,
        args,
        None,
        Gio.DBusCallFlags.NONE,
        30000,
        None,
    ).unpack()


def request(method, signature, args):
    (handle,) = call(
        "org.freedesktop.portal.ScreenCast", method, GLib.Variant(signature, args)
    )
    deadline = time.monotonic() + 60
    while handle not in responses and time.monotonic() < deadline:
        GLib.MainContext.default().iteration(False)
        time.sleep(0.01)
    if handle not in responses:
        fail(f"{method} timed out")
    return responses.pop(handle)


def opts(token):
    return {"handle_token": GLib.Variant("s", token)}


create_opts = opts("create")
create_opts["session_handle_token"] = GLib.Variant("s", f"tuna52_{os.getpid()}")
code, result = request("CreateSession", "(a{sv})", (create_opts,))
if code != 0:
    fail(f"CreateSession failed with response {code}")
session = result["session_handle"]

select_opts = opts("select")
select_opts.update(
    {
        "types": GLib.Variant("u", 1),
        "multiple": GLib.Variant("b", False),
        "cursor_mode": GLib.Variant("u", 1),
    }
)
code, result = request("SelectSources", "(oa{sv})", (session, select_opts))
if code != 0:
    fail(f"SelectSources failed with response {code}")

code, result = request("Start", "(osa{sv})", (session, "", opts("start")))
OUT.with_suffix(".response.json").write_text(
    json.dumps({"response": code, "results": result}, indent=2)
)
if code != 0:
    fail(f"Start failed with response {code}: {result}")

streams = result.get("streams") or []
if not streams:
    fail(f"Start returned no streams: {result}")
node_id, stream_props = streams[0]
pipewire_serial = stream_props.get("pipewire-serial")
if not isinstance(pipewire_serial, int) or isinstance(pipewire_serial, bool) or pipewire_serial <= 0:
    fail(f"Start returned invalid pipewire-serial {pipewire_serial!r} in {stream_props!r}")

reply, fds = bus.call_with_unix_fd_list_sync(
    "org.freedesktop.portal.Desktop",
    "/org/freedesktop/portal/desktop",
    "org.freedesktop.portal.ScreenCast",
    "OpenPipeWireRemote",
    GLib.Variant("(oa{sv})", (session, {})),
    None,
    Gio.DBusCallFlags.NONE,
    30000,
    None,
    None,
)
fd = fds.get(reply.unpack()[0])
try:
    cmd = [
        "gst-launch-1.0",
        "-q",
        "pipewiresrc",
        f"fd={fd}",
        f"path={node_id}",
        "num-buffers=1",
        "!",
        "videoconvert",
        "!",
        "pngenc",
        "!",
        "filesink",
        f"location={OUT}",
    ]
    subprocess.run(cmd, pass_fds=(fd,), check=True, timeout=30)
finally:
    os.close(fd)

if not OUT.is_file() or OUT.stat().st_size == 0:
    fail("PipeWire stream produced no frame")

raw_dump = subprocess.check_output(["pw-dump", "--no-colors"], timeout=5)
OUT.with_name("active-pw-dump.json").write_bytes(raw_dump)
nodes = dump_module.dump_objects(raw_dump)
matching = [
    item
    for item in nodes
    if item.get("id") == node_id and item.get("type") == "PipeWire:Interface:Node"
]
if not matching:
    fail(f"active PipeWire node {node_id} missing from pw-dump")
pw_props = (matching[0].get("info") or {}).get("props") or {}
if pw_props.get("node.name") != "tuna-screen-cast":
    fail(f"node {node_id} has unexpected node.name {pw_props.get('node.name')!r}")
pw_object_serial = pw_props.get("object.serial")
if pw_object_serial != pipewire_serial:
    fail(
        f"portal pipewire-serial {pipewire_serial!r} != PipeWire object.serial {pw_object_serial!r}"
    )

call("org.freedesktop.portal.Session", "Close", None, session)
deadline = time.monotonic() + 2
while time.monotonic() < deadline:
    after_raw = subprocess.check_output(["pw-dump", "--no-colors"], timeout=2)
    after_nodes = dump_module.dump_objects(after_raw)
    if not any(
        item.get("id") == node_id and item.get("type") == "PipeWire:Interface:Node"
        for item in after_nodes
    ):
        break
    time.sleep(0.05)
else:
    fail(f"PipeWire node {node_id} remained after Session.Close")

receipt = {
    "mutter_screencast_version": mutter_version,
    "impl_screencast_version": impl_version,
    "node_id": node_id,
    "pipewire_serial": pipewire_serial,
    "pw_object_serial": pw_object_serial,
    "frame_bytes": OUT.stat().st_size,
}
OUT.with_name("serial-proof.json").write_text(json.dumps(receipt, indent=2) + "\n")
ASSERTIONS.write_text(
    f"{GATE} pass xdg-desktop-portal-gnome 52 (main) started ScreenCast stream node {node_id} "
    f"with pipewire-serial {pipewire_serial} matching PipeWire object.serial and consumed a frame\n"
)
print(ASSERTIONS.read_text().strip())
