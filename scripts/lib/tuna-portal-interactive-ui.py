#!/usr/bin/python3
"""Answer an app's interactive Screenshot request in the shell's screenshot UI.

Usage: tuna-portal-interactive-ui.py OUT.png interactive-cancel|interactive-area

With real pointer and key input on the nested host: Escape, or a dragged
area across the test window's left edge and Return. Writes the host's
framebuffer with the UI open (OUT.screen.png) and the area the UI says is
selected (OUT.area.json) for tuna-portal-screenshot-client.py to check."""
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import time

out, mode = Path(sys.argv[1]), sys.argv[2]
state_path = Path(os.environ["TUNA_COMPOSITOR_STATE"])
AREA_WIDTH, AREA_HEIGHT = 320, 160


def xdotool(*args):
    return subprocess.run(["xdotool", *map(str, args)], check=True, text=True,
                          stdout=subprocess.PIPE, timeout=10).stdout


def state():
    # The compositor replaces the file; a read can still meet a partial one.
    try:
        return json.loads(state_path.read_text())
    except ValueError:
        return {}


def until(what, check, seconds=15):
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        if (found := check()):
            return found
        time.sleep(.1)
    raise RuntimeError("timed out waiting for " + what)


def ui_shown():
    return any(layer["namespace"] == "tuna-screenshot-ui" for layer in state().get("layers", []))


def selected_area():
    dump = out.with_suffix(".a11y.json")
    subprocess.run([sys.executable, str(Path(__file__).with_name("tuna-a11y-dump.py")),
                    "tuna-shell-gtk", str(dump), "10"], check=True, stdout=subprocess.DEVNULL)
    for node in json.loads(dump.read_text()):
        found = re.fullmatch(r"Selected area at x (\d+), y (\d+), width (\d+), height (\d+)", node["name"])
        if found and node["showing"]:
            return [int(value) for value in found.groups()]
    return None


until("the screenshot UI", ui_shown)
hosts = xdotool("search", "--onlyvisible", "--name", "^Smithay").split()
if len(hosts) != 1:
    raise RuntimeError("expected one nested compositor host window")
xdotool("windowfocus", "--sync", hosts[0])
until("the initial selection", selected_area)
if mode == "interactive-cancel":
    xdotool("key", "Escape")
else:
    windows = [w for w in state()["windows"] if (w.get("app_id") or "").startswith("tuna-test")]
    if len(windows) != 1:
        raise RuntimeError("expected the one test window, got " + json.dumps(windows))
    x, y = windows[0]["rect"][0] - 100, windows[0]["rect"][1] + 60
    want = [x, y, AREA_WIDTH, AREA_HEIGHT]
    xdotool("mousemove", "--window", hosts[0], x, y)
    xdotool("mousedown", 1)
    for step in (4, 2, 1):
        xdotool("mousemove", "--window", hosts[0], x + AREA_WIDTH // step, y + AREA_HEIGHT // step)
        time.sleep(.1)
    xdotool("mouseup", 1)
    until("the dragged area " + str(want), lambda: selected_area() == want)
    # The pointer is not part of the picture: out of the compared area.
    xdotool("mousemove", "--window", hosts[0], x + AREA_WIDTH + 60, y + AREA_HEIGHT + 60)
    time.sleep(.5)
    subprocess.run(["scrot", str(out.with_suffix(".screen.png"))], check=True)
    out.with_suffix(".area.json").write_text(json.dumps(want))
    xdotool("key", "Return")
until("the screenshot UI to close", lambda: not ui_shown())
print("actual screenshot UI: " + mode)
