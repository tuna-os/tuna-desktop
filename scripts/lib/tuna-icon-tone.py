#!/usr/bin/env python3
"""Check the tone of an extension's icon (G-EXTENSIONS, #1969, #2576).

Usage: tuna-icon-tone.py A11Y.json SCREEN.png NAME normal|accent|warning|error
                         [off|on STATE.json]

A11Y.json is a tuna-a11y-dump.py dump and SCREEN.png the screen at the same
moment; the panel starts at the screen's origin. The showing button NAME (an
indicator or a panel menu) must have the tone, and only it, as its accessible
description, and its pixels the tone's hue: libadwaita's accent is blue here
(the proof pins it), its warning amber and its error red. The panel, its text
and an untoned icon are greys.

With off or on, NAME is a Quick Settings toggle in that state instead, and
STATE.json the compositor's state, which says where the open popup is. One
that is on keeps its icon's own colour for accent, so only its description
is checked. Exits 1 with the reason otherwise.
"""
import colorsys
import json
import sys

# Fewest pixels of a 16-pixel symbolic icon that must show the tone.
ENOUGH = 10
TONES = ("accent", "warning", "error")


def tone_of(pixel):
    """The tone an RGB pixel shows, or None for a grey."""
    if max(pixel) - min(pixel) < 60:
        return None
    hue = colorsys.rgb_to_hsv(*(c / 255 for c in pixel))[0] * 360
    if 25 <= hue <= 65:
        return "warning"
    if hue < 20 or hue > 340:
        return "error"
    if 190 <= hue <= 230:
        return "accent"
    return "other"


def find(nodes, name, roles):
    """The showing node `name` with bounds and one of `roles`, or None."""
    return next((n for n in nodes if n.get("showing") and n.get("name") == name
                 and n["role"] in roles and n.get("bounds")), None)


def undescribed(node, tone):
    """Why the node's description does not say `tone`, or None."""
    described = node.get("description", "").split(", ")[-1]
    spoken = described if described in TONES else "normal"
    if spoken != tone:
        return f"described as {node.get('description')!r}, not {tone}"
    return None


def uncoloured(name, shown, tone):
    """Why the RGB pixels `shown` do not hold an icon in `tone`, or None."""
    shown = [tone_of(p) for p in shown]
    counts = {t: shown.count(t) for t in (*TONES, "other")}
    print(f"{name}: {tone}, {counts}")
    if tone == "normal":
        toned = max(counts[t] for t in TONES) >= ENOUGH
        return f"an untoned icon is coloured: {counts}" if toned else None
    if counts[tone] < ENOUGH or counts[tone] != max(counts.values()):
        return f"the icon is not in the {tone} colour: {counts}"
    return None


def problem(nodes, pixels, name, tone):
    """Why the panel button is not in `tone`, or None. `pixels(box)` lists the
    RGB pixels inside (left, top, right, bottom)."""
    # A panel menu is a button around a same-named "menu"; the button is
    # the one described.
    button = find(nodes, name, ("button", "push button"))
    if button is None:
        return f"no showing button {name!r} with bounds"
    x, y, width, height = button["bounds"]
    return undescribed(button, tone) or uncoloured(
        name, pixels((x, y, x + width, y + height)), tone)


def toggle_problem(nodes, pixels, name, tone, checked, compositor):
    """Why the Quick Settings toggle is not `checked` ("on" or "off") and in
    `tone`, or None. `compositor` is the compositor's state."""
    toggle = find(nodes, name, ("toggle button",))
    if toggle is None:
        return f"no showing toggle {name!r} with bounds"
    if toggle["checked"] != (checked == "on"):
        return f"the toggle is not {checked}"
    why = undescribed(toggle, tone)
    if why or (checked == "on" and tone == "accent"):
        return why
    # GTK's bounds are relative to the popover, not the screen. Its scroll
    # pane is centred in the popup (equal padding), whose place on screen the
    # compositor knows.
    popups = [p["rect"] for layer in compositor["layers"] for p in layer["popups"]]
    panes = [n["bounds"] for n in nodes
             if n["role"] == "scroll pane" and n.get("showing") and n.get("bounds")]
    if len(popups) != 1 or len(panes) != 1:
        return f"{len(popups)} open popups and {len(panes)} scroll panes, not one of each"
    (left, top, across, down), (px, py, pw, ph) = popups[0], panes[0]
    x, y, width, height = toggle["bounds"]
    if y < py or y + height > py + ph:
        return "the toggle is scrolled out of view"
    x += round(left + across / 2 - px - pw / 2)
    y += round(top + down / 2 - py - ph / 2)
    return uncoloured(name, pixels((x, y, x + width, y + height)), tone)


def main():
    from PIL import Image

    dump, screen, name, tone, *toggle = sys.argv[1:]
    with open(dump) as file:
        nodes = json.load(file)
    image = Image.open(screen).convert("RGB")

    def pixels(box):
        return list(image.crop(box).getdata())

    if toggle:
        checked, state = toggle
        with open(state) as file:
            why = toggle_problem(nodes, pixels, name, tone, checked, json.load(file))
    else:
        why = problem(nodes, pixels, name, tone)
    if why:
        print(f"tuna-icon-tone: {why}", file=sys.stderr)
    return 1 if why else 0


if __name__ == "__main__":
    sys.exit(main())
