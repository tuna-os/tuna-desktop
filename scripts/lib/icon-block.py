#!/usr/bin/env python3
"""Whether a screenshot shows the TunaProofIcons fixture's magenta icon.

Usage: icon-block.py icon|absent SCREENSHOT

Prints the largest solid magenta square and the magenta pixel count.
"icon" succeeds when that square is the size of an app icon, "absent" when
there is essentially no magenta.
"""
import sys

from PIL import Image, ImageChops

ICON_SIDES = range(48, 161)
STRAY_PIXELS = 50


def measure(image):
    """(side of the largest solid magenta square, magenta pixels)."""
    red, green, blue = image.convert("RGB").split()
    mask = ImageChops.darker(
        ImageChops.darker(red.point(lambda v: 255 * (v >= 230)), blue.point(lambda v: 255 * (v >= 230))),
        green.point(lambda v: 255 * (v <= 25)))
    box = mask.getbbox()
    if box is None:
        return 0, 0
    mask = mask.crop(box)
    width, height = mask.size
    data = mask.tobytes()
    best, above = 0, [0] * (width + 1)
    for y in range(height):
        # Each entry is the side of the solid square ending at that pixel.
        row = [0] * (width + 1)
        for x, value in enumerate(data[y * width:(y + 1) * width], 1):
            if value:
                row[x] = 1 + min(above[x - 1], above[x], row[x - 1])
        best = max(best, max(row))
        above = row
    return best, data.count(255)


def matches(want, side, total):
    return side in ICON_SIDES if want == "icon" else total < STRAY_PIXELS


def main(argv):
    if len(argv) != 3 or argv[1] not in ("icon", "absent"):
        raise SystemExit(__doc__)
    side, total = measure(Image.open(argv[2]))
    print(f"largest magenta square {side} px, {total} magenta pixels")
    return 0 if matches(argv[1], side, total) else 1


if __name__ == "__main__":
    sys.exit(main(sys.argv))
