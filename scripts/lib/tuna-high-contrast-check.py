#!/usr/bin/env python3
"""G-A11Y-HIGH-CONTRAST's frame check (tuna-a11y-focus-proof.sh, #351).

Usage:
  tuna-high-contrast-check.py controls DUMP.json STATE.json ON_DUMP.json ON_STATE.json OFF ON AGAIN NAME...
  tuna-high-contrast-check.py text DUMP.json OFF ON AGAIN NAME
  tuna-high-contrast-check.py dash STATE.json OFF ON AGAIN

OFF, ON and AGAIN are frames (PNG) of one open surface with
org.gnome.desktop.a11y.interface high-contrast off, on, and off again.
DUMP is the shell's accessible tree with that surface open; ON_DUMP and
ON_STATE are taken again with high contrast on, as the menu then changes
size and its buttons move (#2980).

`controls` takes unchecked buttons of the open panel menu. STATE is the
compositor's state: GTK reports a popover's bounds in its own frame, so
its scroll pane, centred in the popup, pins them to the screen. Each
button must have no outline in OFF and one well above its fill in ON, on a
darker menu.

`text` takes a label of a full-screen dialog, whose bounds are the
screen's. Its text must stand out from the dialog's card more in ON than
in OFF.

`dash` takes the open overview. The compositor's state places the dash's
layer, and its top padding is read: no edge in OFF, one well above its
fill in ON.

Each must be in AGAIN as they were in OFF. Only the named nodes' own
rectangles are read, so a clock or a status that changes by itself does
not count.
"""
import collections
import json
import sys

# Of 255: an outline drawn at 40% white is about 70 over a button's fill.
FLAT = 10
OUTLINE = 40
# #36363a to #1a1a1a is 28.
DARKER = 15
# #c4c4c7 on #36363a to white on #1a1a1a is about 85 at full coverage.
TEXT_GAIN = 40
# The same surface drawn twice.
SAME = 3


def luminance(pixel):
    return 0.299 * pixel[0] + 0.587 * pixel[1] + 0.114 * pixel[2]


def bounds(nodes, name, roles=None):
    """The rectangle of the one showing node NAME, or an error."""
    found = [n["bounds"] for n in nodes
             if n.get("name") == name and n.get("showing") and n.get("bounds")
             and n["bounds"][2] > 0 and n["bounds"][3] > 0
             and (roles is None or n.get("role") in roles)
             and not n.get("checked")]
    if len(found) != 1:
        raise ValueError(f"{len(found)} showing nodes {name!r} with bounds, not one")
    return found[0]


def in_popup(nodes, state, rect):
    """RECT, in the open popover's frame, on the screen."""
    popups = [p["rect"] for layer in state["layers"] for p in layer.get("popups", [])]
    panes = [n["bounds"] for n in nodes
             if n.get("role") == "scroll pane" and n.get("showing") and n.get("bounds")]
    if len(popups) != 1 or len(panes) != 1:
        raise ValueError(f"{len(popups)} open popups and {len(panes)} scroll panes, not one of each")
    (left, top, across, down), (px, py, pw, ph) = popups[0], panes[0]
    x, y, width, height = rect
    if y < py or y + height > py + ph:
        raise ValueError("the control is scrolled out of view")
    return [x + round(left + across / 2 - px - pw / 2),
            y + round(top + down / 2 - py - ph / 2), width, height]


def button_look(pixel, rect):
    """(menu, fill, outline) luminance down the middle of a button's top
    edge: above it, inside it short of its label, and the brightest between."""
    x, y, width, _ = rect
    column = [luminance(pixel(x + width // 2, y + row)) for row in range(-4, 8)]
    return column[0], column[-1], max(column)


def text_look(pixel, rect):
    """(background, text) luminance: the commonest pixel and the brightest."""
    x, y, width, height = rect
    values = [round(luminance(pixel(i, j)))
              for j in range(y, y + height) for i in range(x, x + width)]
    return collections.Counter(values).most_common(1)[0][0], max(values)


def restored(off, again, rect):
    x, y, width, height = rect
    return all(abs(a - b) <= SAME
               for j in range(y - 4, y + height + 4) for i in range(x - 4, x + width + 4)
               for a, b in zip(off(i, j), again(i, j)))


def control_problem(off, on, again, rect, rect_on=None):
    """Why the button at RECT (at RECT_ON with high contrast on) did not turn
    high contrast and back, or None."""
    menu, fill, peak = button_look(off, rect)
    menu_on, fill_on, peak_on = button_look(on, rect_on or rect)
    print(f"  menu {menu:.0f} -> {menu_on:.0f}, fill {fill:.0f} -> {fill_on:.0f}, "
          f"outline {peak:.0f} -> {peak_on:.0f}")
    if fill - menu < FLAT:
        return "no button where the accessible tree has one"
    if peak - fill > FLAT:
        return "it is outlined with high contrast off"
    if peak_on - fill_on < OUTLINE:
        return "high contrast gave it no outline"
    if menu - menu_on < DARKER:
        return "high contrast did not darken the menu behind it"
    return None if restored(off, again, rect) else "it did not return to its look with high contrast off"


def dash_rect(state):
    """The rectangle of the dash's layer surface, on the screen."""
    found = [layer["rect"] for layer in state["layers"]
             if layer.get("namespace") == "tuna-shell-dash"]
    if len(found) != 1:
        raise ValueError(f"{len(found)} dash layers, not one")
    return found[0]


def dash_problem(off, on, again, rect):
    """Why the dash at RECT did not gain and lose its edge, or None."""
    x, y, width, _ = rect
    # A quarter along: a preview's app icon, drawn over the dash, can hang
    # into the middle of its top edge.
    clear = x + width // 4

    def look(pixel):
        # Down from the surface's top, short of the icons 12px below it.
        column = [luminance(pixel(clear, y + row)) for row in range(8)]
        return column[-1], max(column)

    (fill, peak), (fill_on, peak_on) = look(off), look(on)
    print(f"  fill {fill:.0f} -> {fill_on:.0f}, outline {peak:.0f} -> {peak_on:.0f}")
    if peak - fill > FLAT:
        return "it is outlined with high contrast off"
    if peak_on - fill_on < OUTLINE:
        return "high contrast gave it no outline"
    # `restored` reads 4px around what it is given.
    strip = [clear - 16, y + 4, 32, 4]
    return None if restored(off, again, strip) else "it did not return to its look with high contrast off"


def text_problem(off, on, again, rect):
    """Why the text in RECT did not gain contrast and lose it again, or None."""
    (back, text), (back_on, text_on) = text_look(off, rect), text_look(on, rect)
    print(f"  card {back} -> {back_on}, text {text} -> {text_on}")
    if text - back < FLAT:
        return "no text where the accessible tree has some"
    if back - back_on < DARKER:
        return "high contrast did not darken the card"
    if (text_on - back_on) - (text - back) < TEXT_GAIN:
        return "its text did not gain contrast"
    return None if restored(off, again, rect) else "it did not return to its look with high contrast off"


def load(path):
    with open(path) as file:
        return json.load(file)


def main(argv):
    from PIL import Image

    def frame(path):
        return Image.open(path).convert("RGB")

    if argv[:1] == ["controls"] and len(argv) >= 9:
        dumps = [(load(argv[1]), load(argv[2])), (load(argv[3]), load(argv[4]))]
        paths, names, check = argv[5:8], argv[8:], control_problem
    elif argv[:1] == ["text"] and len(argv) == 6:
        dumps = [(load(argv[1]), None)]
        paths, names, check = argv[2:5], argv[5:], text_problem
    elif argv[:1] == ["dash"] and len(argv) == 5:
        dumps = [(None, load(argv[1]))]
        paths, names, check = argv[2:5], ["dash"], dash_problem
    else:
        print(__doc__, file=sys.stderr)
        return 2
    frames = [frame(path) for path in paths]
    pixels = [lambda x, y, image=image: image.getpixel((x, y)) for image in frames]
    for name in names:
        print(f"tuna-high-contrast-check: {name}")
        try:
            rects = [dash_rect(state) if nodes is None else
                     bounds(nodes, name) if state is None else
                     in_popup(nodes, state, bounds(nodes, name, ("button", "push button", "toggle button")))
                     for nodes, state in dumps]
            problem = check(*pixels, *rects)
        except (ValueError, IndexError) as error:
            problem = str(error)
        if problem:
            print(f"tuna-high-contrast-check: {name}: {problem}", file=sys.stderr)
            return 1
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
