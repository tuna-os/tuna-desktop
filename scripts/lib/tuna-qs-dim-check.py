#!/usr/bin/env python3
"""G-QS-DIM-ALL's frame check (tuna-qs-dim-proof.sh).

Usage:
  tuna-qs-dim-check.py CLOSED.png OPEN.png MENU.png PANEL

CLOSED has quick settings closed, OPEN has it open and MENU has a toggle's
menu open in it. The panel is what OPEN shows that CLOSED lacks, under the
PANEL-pixel top bar. GNOME 51 dims everything in it but the open menu
(quickSettings.js `_setDimmed`; style.css dims to 60%).

The open menu takes a row under its toggle's row, so from the panel's top
down to the menu every row is laid out alike in OPEN and MENU and each lit
pixel there either dimmed to 60% or, where a toggle was left out of the
dimming, kept its value. The check follows those rows down until one no
longer reads so (the menu's top), and fails when they hold as many
unchanged lit pixels as a fifth of one 176x48 toggle.
"""
import sys

from PIL import Image, ImageChops

# A fifth of a 176x48 toggle: an undimmed one keeps far more.
UNCHANGED_LIMIT = 176 * 48 // 5
# Lit: brighter than the panel's own background, which dims too.
LIT = 60
DIM = 0.6


def luminance(pixel):
    return 0.299 * pixel[0] + 0.587 * pixel[1] + 0.114 * pixel[2]


def panel_box(closed, opened, panel):
    red, green, blue = ImageChops.difference(closed, opened).split()
    peak = ImageChops.lighter(ImageChops.lighter(red, green), blue)
    width, height = closed.size
    shown = peak.point(lambda v: 255 if v > 40 else 0).crop((0, panel, width, height)).getbbox()
    if shown is None:
        return None
    return (shown[0], shown[1] + panel, shown[2], shown[3] + panel)


def main(closed, opened, menu, panel):
    frames = [Image.open(path).convert("RGB") for path in (closed, opened, menu)]
    if len({frame.size for frame in frames}) != 1:
        print("tuna-qs-dim-check: the frames differ in size", file=sys.stderr)
        return 1
    box = panel_box(frames[0], frames[1], int(panel))
    if box is None:
        print("tuna-qs-dim-check: quick settings did not open", file=sys.stderr)
        return 1
    before, after = frames[1].load(), frames[2].load()
    kept, dimmed, menu_top, rows = 0, 0, None, []
    for y in range(box[1], box[3]):
        lit = dim = same = 0
        for x in range(box[0], box[2]):
            was, now = before[x, y], after[x, y]
            if luminance(was) <= LIT:
                continue
            lit += 1
            if all(abs(a - b) <= 2 for a, b in zip(was, now)):
                same += 1
            elif all(abs(b - DIM * a) <= 8 for a, b in zip(was, now)):
                dim += 1
        if lit < 20:
            continue
        if (dim + same) / lit < 0.95:
            menu_top = y
            break
        kept += same
        dimmed += dim
        if same:
            rows.append(y)
    print(f"tuna-qs-dim-check: panel {box}, laid out alike down to y={menu_top}: "
          f"{dimmed} lit pixels dimmed, {kept} unchanged"
          + (f" (rows {rows[0]}..{rows[-1]})" if rows else ""))
    if menu_top is None:
        print("tuna-qs-dim-check: no open menu changed the panel's layout", file=sys.stderr)
        return 1
    if dimmed < UNCHANGED_LIMIT:
        print("tuna-qs-dim-check: the panel above the menu did not dim", file=sys.stderr)
        return 1
    if kept >= UNCHANGED_LIMIT:
        print(f"tuna-qs-dim-check: {kept} lit pixels kept their brightness: a toggle is not dimmed",
              file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    if len(sys.argv) != 5:
        print(__doc__, file=sys.stderr)
        sys.exit(2)
    sys.exit(main(*sys.argv[1:]))
