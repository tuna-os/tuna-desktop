#!/usr/bin/env python3
"""Where a quick-settings control is on the screen, for G-QS-EDIT's drags.

Usage: tuna-qs-point.py DUMP.json STATE.json NAME ROLE [DX DY]

Prints "X Y": the middle of the one showing node NAME with ROLE in the
open quick-settings popover, moved by DX, DY. GTK reports a popover's
bounds in its own frame; the scroll pane and the hidden tray under it,
centred together in the popup the compositor placed, pin them to the
screen (tuna-high-contrast-check.py). NAME "Hidden tray" is a point in
the tray, which opens under the scroll pane once a toggle is held.
ROLE "button" and "push button" are one role: at-spi versions differ in
which they report for a plain button. "toggle button" stays distinct.
"""
import importlib.util
import json
import pathlib
import sys

spec = importlib.util.spec_from_file_location(
    "high_contrast", pathlib.Path(__file__).with_name("tuna-high-contrast-check.py"))
high_contrast = importlib.util.module_from_spec(spec)
spec.loader.exec_module(high_contrast)


# style.css `.qs-tray`: margin-top 12, padding 6 12 12, border 1, min-height 48.
TRAY_MARGIN, TRAY_BOTTOM, TRAY_HEIGHT = 12, 13, 48


PLAIN_BUTTON = ("button", "push button")


def with_tray(nodes):
    """NODES with the scroll pane grown by the hidden tray, when it shows."""
    panes = [n for n in nodes if n.get("role") == "scroll pane" and n.get("showing") and n.get("bounds")]
    if len(panes) != 1 or not any(n.get("name") == "Hidden" and n.get("showing") for n in nodes):
        return nodes
    px, py, pw, ph = panes[0]["bounds"]
    below = [n["bounds"][1] + n["bounds"][3] for n in nodes
             if n.get("showing") and n.get("bounds") and n["bounds"][3] > 0 and n["bounds"][1] >= py + ph]
    bottom = max(max(below, default=py + ph) + TRAY_BOTTOM, py + ph + TRAY_MARGIN + TRAY_HEIGHT)
    return [dict(n, bounds=[px, py, pw, bottom - py]) if n is panes[0] else n for n in nodes]


def main(argv):
    if len(argv) not in (5, 7):
        print(__doc__, file=sys.stderr)
        return 2
    nodes = json.loads(pathlib.Path(argv[1]).read_text())
    state = json.loads(pathlib.Path(argv[2]).read_text())
    name, role = argv[3], argv[4]
    dx, dy = (int(argv[5]), int(argv[6])) if len(argv) == 7 else (0, 0)
    if name == "Hidden tray":
        panes = [n["bounds"] for n in nodes if n.get("role") == "scroll pane" and n.get("showing")]
        if len(panes) != 1:
            print("tuna-qs-point: no one scroll pane", file=sys.stderr)
            return 1
        px, py, pw, ph = panes[0]
        x, y, _, _ = high_contrast.in_popup(nodes, state, [px, py + ph - 1, pw, 1])
        print(f"{x + pw // 2 + dx} {y + 1 + TRAY_MARGIN + TRAY_HEIGHT // 2 + dy}")
        return 0
    nodes = with_tray(nodes)
    roles = PLAIN_BUTTON if role in PLAIN_BUTTON else (role,)
    try:
        found = [n["bounds"] for n in nodes
                 if n.get("name") == name and n.get("role") in roles and n.get("showing")
                 and n.get("bounds") and n["bounds"][2] > 0 and n["bounds"][3] > 0]
        if len(found) != 1:
            raise ValueError(f"{len(found)} showing {role} nodes with bounds, not one")
        x, y, width, height = high_contrast.in_popup(nodes, state, found[0])
    except ValueError as error:
        print(f"tuna-qs-point: {name}: {error}", file=sys.stderr)
        return 1
    print(f"{x + width // 2 + dx} {y + height // 2 + dy}")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
