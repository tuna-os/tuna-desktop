#!/usr/bin/python3
"""Pick a color through the installed Screenshot portal, as an app does.

Usage: tuna-portal-pick-color.py OUT pick|cancel|revoke|locked

Calls org.freedesktop.portal.Screenshot.PickColor and answers the shell's
picker with real pointer and key input on the nested host. `pick` clicks two
points and compares each color with the host's framebuffer from before the
picker opened; `cancel` presses Escape; `revoke` writes OUT.picking and waits
for the caller to lock the session; `locked` runs in a locked session. No
mode may leave a picture of the screen behind."""
import json
import os
from pathlib import Path
import subprocess
import sys
import time
import gi
gi.require_version("GdkPixbuf", "2.0")
from gi.repository import Gio, GLib, GdkPixbuf
sys.path.insert(0, str(Path(__file__).resolve().parent))
from tuna_portal_area import check_color, pixel  # noqa: E402

out, mode = Path(sys.argv[1]), sys.argv[2]
if mode not in ("pick", "cancel", "revoke", "locked"):
    sys.exit("unknown mode " + mode)
state_path = Path(os.environ["TUNA_COMPOSITOR_STATE"])
pictures = Path(os.environ["XDG_RUNTIME_DIR"]) / "tuna-screenshot-outputs"
bus = Gio.bus_get_sync(Gio.BusType.SESSION, None)
responses = {}


def response(_bus, _sender, path, _interface, _signal, params, _data):
    responses[path] = params.unpack()


bus.signal_subscribe(None, "org.freedesktop.portal.Request", "Response", None, None,
                     Gio.DBusSignalFlags.NONE, response, None)


def xdotool(*args):
    return subprocess.run(["xdotool", *map(str, args)], check=True, text=True,
                          stdout=subprocess.PIPE, timeout=10).stdout


def state():
    # The compositor replaces the file; a read can still meet a partial one.
    try:
        return json.loads(state_path.read_text())
    except ValueError:
        return {}


def picker_shown():
    return any(layer["namespace"] == "tuna-screenshot-ui" for layer in state().get("layers", []))


def until(what, check, seconds=15):
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        GLib.MainContext.default().iteration(False)
        if check():
            return
        time.sleep(.02)
    raise RuntimeError("timed out waiting for " + what)


def ask(token):
    handle, = bus.call_sync(
        "org.freedesktop.portal.Desktop", "/org/freedesktop/portal/desktop",
        "org.freedesktop.portal.Screenshot", "PickColor",
        GLib.Variant("(sa{sv})", ("", {"handle_token": GLib.Variant("s", token)})),
        None, Gio.DBusCallFlags.NONE, 30000, None).unpack()
    return handle


def unanswered(handle, seconds=1):
    """The app must learn nothing before the user decides."""
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        GLib.MainContext.default().iteration(False)
        if handle in responses:
            raise RuntimeError("PickColor answered before a click: " + str(responses[handle]))
        time.sleep(.01)


def answer(handle, seconds=15):
    until("the PickColor response", lambda: handle in responses, seconds)
    return responses.pop(handle)


def no_color(code, results, expected=None):
    if code == 0 or "color" in results or (expected is not None and code != expected):
        raise RuntimeError(f"{mode} answered {code} with {results}")


def screen(name):
    path = out.with_suffix(name)
    subprocess.run(["scrot", "--overwrite", str(path)], check=True, timeout=10)
    pixbuf = GdkPixbuf.Pixbuf.new_from_file(str(path))
    width, height, stride = pixbuf.get_width(), pixbuf.get_height(), pixbuf.get_rowstride()
    channels, data = pixbuf.get_n_channels(), pixbuf.get_pixels()
    return width, height, b"".join(
        data[row * stride + x * channels:row * stride + x * channels + 3]
        for row in range(height) for x in range(width))


def focus_host():
    hosts = xdotool("search", "--onlyvisible", "--name", "^Smithay").split()
    if len(hosts) != 1:
        raise RuntimeError("expected one nested compositor host window")
    xdotool("windowfocus", "--sync", hosts[0])
    return hosts[0]


def pick():
    host = focus_host()
    windows = [w for w in state()["windows"] if (w.get("app_id") or "").startswith("tuna-test")]
    if len(windows) != 1:
        raise RuntimeError("expected the one test window, got " + json.dumps(windows))
    x, y, width, height = windows[0]["rect"]
    # The window's own color, left of its title, and the wallpaper beside it.
    points = [(x + 60, y + 90), (x - 100, y + 60)]
    picks = []
    for index, point in enumerate(points):
        # The pointer is not part of the color: away from both points.
        xdotool("mousemove", "--window", host, x + width // 2, y + height // 2)
        time.sleep(.5)
        before = screen(f".{index}.screen.png")
        handle = ask(f"pick{index}")
        until("the color picker", picker_shown)
        xdotool("mousemove", "--window", host, *point)
        unanswered(handle)
        screen(f".{index}.picker.png")
        xdotool("click", 1)
        code, results = answer(handle)
        if code != 0:
            raise RuntimeError(f"PickColor failed: {code}")
        want = pixel(before, *point)
        check_color(results["color"], want)
        until("the color picker to close", lambda: not picker_shown())
        picks.append({"point": point, "screen": want, "color": results["color"]})
    if max(abs(a - b) for a, b in zip(picks[0]["screen"], picks[1]["screen"])) < 48:
        raise RuntimeError("the two points look alike: " + json.dumps(picks))
    return picks


def cancel():
    focus_host()
    handle = ask("cancel")
    until("the color picker", picker_shown)
    unanswered(handle)
    xdotool("key", "Escape")
    code, results = answer(handle)
    no_color(code, results, 1)
    until("the color picker to close", lambda: not picker_shown())
    return {"response": code}


def revoke():
    handle = ask("revoke")
    until("the color picker", picker_shown)
    unanswered(handle)
    out.with_suffix(".picking").write_text(mode)
    code, results = answer(handle, 30)
    no_color(code, results, 1)
    until("the lock", lambda: state().get("locked"))
    until("the color picker to close", lambda: not picker_shown())
    return {"response": code}


def locked():
    if not state().get("locked"):
        raise RuntimeError("the session is not locked")
    handle = ask("locked")
    end = time.monotonic() + 2
    while time.monotonic() < end:
        GLib.MainContext.default().iteration(False)
        if picker_shown():
            raise RuntimeError("the color picker opened over the lock screen")
        time.sleep(.02)
    code, results = answer(handle)
    no_color(code, results)
    return {"response": code}


result = {"pick": pick, "cancel": cancel, "revoke": revoke, "locked": locked}[mode]()
left = sorted(path.name for path in pictures.iterdir()) if pictures.exists() else []
if left:
    raise RuntimeError("pictures of the screen left behind: " + str(left))
out.with_suffix(".json").write_text(json.dumps(result, indent=2))
print("actual PickColor " + mode + ": " + json.dumps(result))
