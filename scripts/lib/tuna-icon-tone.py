#!/usr/bin/env python3
"""Check the tone of an extension's panel icon (G-EXTENSIONS, #1969).

Usage: tuna-icon-tone.py A11Y.json SCREEN.png NAME normal|warning|error

A11Y.json is a tuna-a11y-dump.py dump and SCREEN.png the screen at the same
moment; the panel starts at the screen's origin. The showing button NAME must
have the tone, and only it, as its accessible description, and its pixels the
tone's hue: libadwaita's warning is amber and its error red. The panel, its
text and an untoned icon are greys. Exits 1 with the reason otherwise.
"""
import colorsys
import json
import sys

# Fewest pixels of a 16-pixel symbolic icon that must show the tone.
ENOUGH = 10


def tone_of(pixel):
    """The tone an RGB pixel shows, or None for a grey."""
    if max(pixel) - min(pixel) < 60:
        return None
    hue = colorsys.rgb_to_hsv(*(c / 255 for c in pixel))[0] * 360
    if 25 <= hue <= 65:
        return "warning"
    if hue < 20 or hue > 340:
        return "error"
    return "other"


def problem(nodes, pixels, name, tone):
    """Why the button is not in `tone`, or None. `pixels(box)` lists the RGB
    pixels inside (left, top, right, bottom)."""
    button = next((n for n in nodes if n.get("showing") and n.get("name") == name
                   and n["role"] in ("button", "push button")), None)
    if button is None or not button.get("bounds"):
        return f"no showing button {name!r} with bounds"
    described = button.get("description", "").split(", ")[-1]
    spoken = described if described in ("accent", "warning", "error") else "normal"
    if spoken != tone:
        return f"described as {button.get('description')!r}, not {tone}"
    x, y, width, height = button["bounds"]
    shown = [tone_of(p) for p in pixels((x, y, x + width, y + height))]
    counts = {t: shown.count(t) for t in ("warning", "error", "other")}
    print(f"{name}: {described!r}, {counts}")
    if tone == "normal":
        toned = max(counts["warning"], counts["error"]) >= ENOUGH
        return f"an untoned icon is coloured: {counts}" if toned else None
    if counts[tone] < ENOUGH or counts[tone] != max(counts.values()):
        return f"the icon is not in the {tone} colour: {counts}"
    return None


def main():
    from PIL import Image

    dump, screen, name, tone = sys.argv[1:]
    with open(dump) as file:
        nodes = json.load(file)
    image = Image.open(screen).convert("RGB")
    why = problem(nodes, lambda box: list(image.crop(box).getdata()), name, tone)
    if why:
        print(f"tuna-icon-tone: {why}", file=sys.stderr)
    return 1 if why else 0


if __name__ == "__main__":
    sys.exit(main())
