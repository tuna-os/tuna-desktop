#!/usr/bin/python3
"""Where on the screen something of Runa's is: the middle of what has this name, as "X Y".

Usage: where.py DUMP STATE NAME

DUMP is Runa's tree from scripts/lib/tuna-a11y-dump.py, whose rectangles are those within a
surface. STATE is the compositor's state.json, which has where the surfaces are: the one of the same
size is it. The lock screen is not among those and covers the monitor. Exits with 1 when there is no
such thing.
"""
import json
import sys

dump, state, name = sys.argv[1:]
nodes = json.load(open(dump, encoding="utf-8"))
state = json.load(open(state, encoding="utf-8"))
layers = state["layers"]
layers = [layer["rect"] for layer in layers] + [p["rect"] for layer in layers for p in layer["popups"]]
surface = None
for node in nodes:
    if not node.get("bounds") or not node.get("showing"):
        continue
    x, y, width, height = node["bounds"]
    if node["depth"] == 1:
        same = (r for r in layers if abs(r[2] - width) <= 1 and abs(r[3] - height) <= 1)
        surface = [0, 0] if state.get("locked") and node["name"] == "Lock Screen" else next(same, None)
    elif surface and node["name"] == name and node["role"] != "label":
        print(surface[0] + x + width // 2, surface[1] + y + height // 2)
        sys.exit(0)
sys.exit(1)
